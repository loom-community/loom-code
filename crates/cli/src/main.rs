use std::{collections::BTreeMap, env, fs, path::PathBuf, process::ExitCode};

use anyhow::{Context, Result, ensure};
use clap::Parser;
use loom_core::{
    budget::Limits,
    journal,
    loop_state::{AgentLoop, ApprovalChoice, RuntimeMode},
    provider::{Profile, Provider},
    session::Session,
};
use serde::Deserialize;
use serde_json::json;
use tokio::{runtime::Runtime, sync::mpsc::unbounded_channel};

/// Explore and edit a trusted workspace with approval-gated mutations.
#[derive(Parser)]
#[command(name = "loom-code", version)]
struct Args {
    /// Run a single task and print its JSON result.
    #[arg(short = 'p', long, value_name = "TASK")]
    prompt: Option<String>,
    /// Resume the latest session in this workspace.
    #[arg(long = "continue")]
    resume: bool,
    /// Load a JSON profile (default: $HOME/.loom/code/profile.json).
    #[arg(long, value_name = "FILE")]
    profile: Option<PathBuf>,
    /// Verify a journal and print a summary without opening a session.
    #[arg(long, value_name = "FILE", exclusive = true)]
    audit: Option<PathBuf>,
    /// Permission tier: default, acceptEdits, plan, autonomous (autonomous refuses writes without sandbox).
    #[arg(long, default_value = "default")]
    permission_mode: String,
    /// Headless approval choice: deny (default), once, standing. Use only for trusted tasks.
    #[arg(long, default_value = "deny")]
    approval: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    provider: Profile,
    #[serde(default = "default_limits")]
    limits: Limits,
    #[serde(default)]
    input_usd_per_million: f64,
    #[serde(default)]
    output_usd_per_million: f64,
}

fn default_limits() -> Limits {
    Limits {
        steps: Some(32),
        wall_s: Some(120.0),
        ..Limits::default()
    }
}

impl Config {
    fn load(path: Option<PathBuf>) -> Result<Self> {
        let path = match path {
            Some(path) => path,
            None => PathBuf::from(env::var_os("HOME").context("set HOME or pass --profile FILE")?)
                .join(".loom/code/profile.json"),
        };
        let bytes = fs::read(path).context("cannot read profile, check --profile FILE")?;
        let config: Self = serde_json::from_slice(&bytes).context("invalid JSON profile")?;
        for rate in config.rates() {
            ensure!(rate.is_finite() && rate >= 0.0, "invalid token price");
            ensure!(
                config.limits.cost.is_none() || rate > 0.0,
                "a cost limit requires positive input_usd_per_million and output_usd_per_million"
            );
        }
        Ok(config)
    }

    fn rates(&self) -> [f64; 2] {
        [self.input_usd_per_million, self.output_usd_per_million]
    }
}

fn main() -> ExitCode {
    let args = Args::parse();
    let headless = args.prompt.is_some();
    match run(args) {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            if headless {
                println!(
                    "{}",
                    json!({"stop_reason":"error", "detail":error.to_string(), "answer":"", "session_id":""})
                );
            } else {
                eprintln!("loom-code: {error}");
            }
            ExitCode::from(2)
        }
    }
}

fn run(args: Args) -> Result<u8> {
    if let Some(path) = args.audit {
        let events = journal::verify(path).context("journal verification failed")?;
        let mut counts = BTreeMap::new();
        for event in &events {
            if let Some(kind) = event["kind"].as_str() {
                *counts.entry(kind).or_insert(0usize) += 1;
            }
        }
        let last_hash = events.last().and_then(|e| e["data"]["hash"].as_str());
        let summary = json!({"verified": true, "events": events.len(), "counts": counts, "last_hash": last_hash});
        println!("{summary}");
        return Ok(0);
    }
    let config = Config::load(args.profile)?;
    Runtime::new()?.block_on(start(
        config,
        args.prompt,
        args.resume,
        RuntimeMode::parse(&args.permission_mode)?,
        ApprovalChoice::parse(&args.approval)?,
    ))
}

async fn start(
    config: Config,
    prompt: Option<String>,
    resume: bool,
    mode: RuntimeMode,
    approval: ApprovalChoice,
) -> Result<u8> {
    let rates = config.rates();
    let model = config.provider.model.clone();
    let key =
        env::var(&config.provider.key_env).context("provider key environment variable missing")?;
    let provider = Provider::new(config.provider).context("invalid provider configuration")?;
    let root = env::current_dir()?;
    let mut session = Session::open(&root, resume).context("cannot open session")?;
    session.journal.add_secret(&key);
    drop(key);
    let (events, event_rx) = unbounded_channel();
    let mut agent = AgentLoop::new(root, provider, session, config.limits, rates, events);
    agent.set_mode(mode);
    agent.set_approval(approval);
    if let Some(prompt) = prompt {
        drop(event_rx);
        let outcome = agent.run(prompt).await.context("agent run failed")?;
        println!("{}", serde_json::to_string(&outcome)?);
        return Ok(match outcome.stop_reason.as_str() {
            "completed" => 0,
            "budget_exceeded" => 3,
            "policy_denied" => 4,
            "provider_error" => 5,
            _ => 2,
        });
    }

    let (prompts, mut prompt_rx) = unbounded_channel();
    let (approval_tx, approval_rx) = unbounded_channel();
    agent.set_approval_requests(approval_tx);
    let worker = async {
        while let Some(prompt) = prompt_rx.recv().await {
            agent.run(prompt).await.context("agent run failed")?;
        }
        Ok(())
    };
    tokio::select! {
        result = loom_tui::run(model, prompts, event_rx, approval_rx) => result,
        result = worker => result,
    }?;
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_absent_limits_get_defaults() -> Result<()> {
        let mut data = json!({"provider":{"base_url":"https://example.org/v1","model":"test","key_env":"TEST_KEY"}});
        let file = tempfile::NamedTempFile::new()?;
        let load = |value: &serde_json::Value| -> Result<Config> {
            fs::write(file.path(), value.to_string())?;
            Config::load(Some(file.path().to_owned()))
        };
        let config = load(&data)?;
        assert_eq!(config.rates(), [0.0, 0.0]);
        assert_eq!(config.limits.steps, Some(32));
        assert_eq!(config.limits.wall_s, Some(120.0));
        data["limits"] = json!({"tokens":123});
        let config = load(&data)?;
        assert_eq!(config.limits.steps, None);
        assert_eq!(config.limits.wall_s, None);
        assert_eq!(config.limits.tokens, Some(123));
        Ok(())
    }
}
