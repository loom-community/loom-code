use std::{
    collections::BTreeMap,
    env, fs,
    io::{self, BufRead},
    path::{Path, PathBuf},
    process::ExitCode,
    thread,
};

use anyhow::{Context, Result, ensure};
use clap::Parser;
use loom_code_core::{
    Event,
    budget::Limits,
    fork::fork_session,
    journal,
    loop_state::{AgentLoop, ApprovalChoice, RuntimeMode},
    provider::{Profile, Provider},
    session::Session,
    skills::SkillStore,
    subagent::{Role, SubagentSpec},
};
use serde::Deserialize;
use serde_json::json;
use tokio::{
    runtime::Runtime,
    sync::{mpsc::unbounded_channel, oneshot},
};

mod studio;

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
    /// Fork an existing session: <session-id>[@<seq>] (default: fork at the latest event).
    #[arg(long, value_name = "SESSION[@SEQ]", conflicts_with = "resume")]
    fork: Option<String>,
    /// Load a JSON profile (default: $HOME/.loom/code/profile.json).
    #[arg(long, value_name = "FILE")]
    profile: Option<PathBuf>,
    /// Verify a journal and print a summary without opening a session.
    #[arg(long, value_name = "FILE", exclusive = true)]
    audit: Option<PathBuf>,
    /// Permission tier: default, acceptEdits, plan, autonomous (autonomous refuses writes without sandbox).
    #[arg(long, default_value = "default")]
    permission_mode: String,
    /// Headless approval choice: deny (default), once, standing, or prompt to answer on stdin.
    #[arg(long, default_value = "deny", value_parser = ["deny", "once", "standing", "prompt"])]
    approval: String,
    /// Role-scoped child entry point: explore, implementer, or reviewer.
    #[arg(long, value_parser = ["explore", "implementer", "reviewer"])]
    role: Option<String>,
    /// Child id used for role journal association.
    #[arg(long, requires = "role")]
    child_id: Option<String>,
    /// Parent session id used for role journal association.
    #[arg(long, requires = "role")]
    parent_session: Option<String>,
    /// Serve the local read-only Studio view.
    #[arg(long, conflicts_with_all = ["prompt", "resume", "fork", "audit"])]
    studio: bool,
    /// Bearer token required by Studio requests.
    #[arg(long, requires = "studio")]
    studio_token: Option<String>,
    /// Localhost port for Studio, or 0 for an ephemeral port.
    #[arg(long, default_value_t = 0, requires = "studio")]
    studio_port: u16,
    /// Load MCP server definitions from a JSON file.
    #[arg(long, value_name = "FILE")]
    mcp_config: Option<PathBuf>,
    /// List project and user SKILL.md files.
    #[arg(long = "list-skills", conflicts_with = "skill")]
    list_skills: bool,
    /// Explicitly load one skill and print ordinary tool calls.
    #[arg(long, conflicts_with = "list_skills", value_name = "NAME")]
    skill: Option<String>,
}

fn choice_from_line(line: Option<&str>) -> ApprovalChoice {
    line.and_then(|line| ApprovalChoice::parse(line.trim()).ok())
        .unwrap_or(ApprovalChoice::Deny)
}

fn parse_role(value: &str) -> Result<Role> {
    match value {
        "explore" => Ok(Role::Explore),
        "implementer" => Ok(Role::Implementer),
        "reviewer" => Ok(Role::Reviewer),
        _ => anyhow::bail!("invalid role: {value}"),
    }
}

/// Parsed `--fork` target: a parent session id and an optional inclusive journal seq.
#[derive(Debug, PartialEq, Eq)]
struct ForkSpec {
    session_id: String,
    seq: Option<u64>,
}

fn parse_fork(value: &str) -> Result<ForkSpec> {
    let (id, seq) = match value.split_once('@') {
        Some((id, seq)) => (
            id,
            Some(seq.parse::<u64>().context("invalid fork sequence")?),
        ),
        None => (value, None),
    };
    let session_id = uuid::Uuid::parse_str(id)
        .context("invalid fork session id")?
        .to_string();
    Ok(ForkSpec { session_id, seq })
}

fn resolve_approval(input: &mut impl BufRead) -> ApprovalChoice {
    let mut line = String::new();
    match input.read_line(&mut line) {
        Ok(0) | Err(_) => ApprovalChoice::Deny,
        Ok(_) => choice_from_line(Some(&line)),
    }
}

fn is_budget_warning(event: &Event) -> bool {
    matches!(event, Event::Status(status) if status.starts_with("Budget warning"))
}

/// Core owns the deadline. A detached OS thread lets the CLI exit on timeout
/// even if a pipe supplying stdin stays open forever.
fn spawn_headless_approvals(
    mut requests: tokio::sync::mpsc::UnboundedReceiver<(String, oneshot::Sender<ApprovalChoice>)>,
) {
    thread::spawn(move || {
        while let Some((summary, answer)) = requests.blocking_recv() {
            if answer.is_closed() {
                break;
            }
            let summary = summary
                .strip_suffix("\ny=once s=standing n=deny")
                .unwrap_or(&summary);
            eprintln!("{summary}\nEnter once, standing, or deny:");
            if answer
                .send(resolve_approval(&mut io::stdin().lock()))
                .is_err()
            {
                break;
            }
        }
    });
}

async fn headless_events(mut events: tokio::sync::mpsc::UnboundedReceiver<Event>) {
    while let Some(event) = events.recv().await {
        if is_budget_warning(&event)
            && let Event::Status(status) = event
        {
            eprintln!("{status}");
        }
    }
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
    #[serde(default)]
    mcp: loom_code_core::mcp::McpSettings,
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
    if args.studio {
        let token = args
            .studio_token
            .or_else(|| env::var("LOOM_STUDIO_TOKEN").ok())
            .context("--studio-token or LOOM_STUDIO_TOKEN is required")?;
        let root = studio_data_root(&env::current_dir()?)?;
        let listener = std::net::TcpListener::bind(("127.0.0.1", args.studio_port))?;
        let address = listener.local_addr()?;
        println!(
            "Studio listening at http://{address}/?token={} (Bearer token required)",
            studio::token_query_value(&token)
        );
        studio::serve(
            listener,
            studio::StudioState {
                data_root: root,
                token,
            },
        )?;
        return Ok(0);
    }
    if args.list_skills {
        let root = env::current_dir()?;
        let home = env::var_os("HOME").map(PathBuf::from);
        let store = SkillStore::load(&root, home.as_deref())?;
        println!("{}", serde_json::to_string(store.list())?);
        return Ok(0);
    }
    let skill = if let Some(name) = args.skill {
        let root = env::current_dir()?;
        let home = env::var_os("HOME").map(PathBuf::from);
        Some(SkillStore::load(&root, home.as_deref())?.invoke(&name)?)
    } else {
        None
    };
    let fork = args.fork.as_deref().map(parse_fork).transpose()?;
    let mut config = Config::load(args.profile)?;
    if let Some(path) = args.mcp_config {
        let bytes = fs::read(path).context("cannot read MCP config")?;
        config.mcp = serde_json::from_slice(&bytes).context("invalid MCP config JSON")?;
    }
    let approval = if args.approval == "prompt" {
        None
    } else {
        Some(ApprovalChoice::parse(&args.approval)?)
    };
    Runtime::new()?.block_on(start(
        config,
        args.prompt,
        skill,
        args.resume,
        fork,
        RuntimeMode::parse(&args.permission_mode)?,
        approval,
        args.role.map(|r| parse_role(&r)).transpose()?,
        args.child_id,
        args.parent_session,
    ))
}

fn studio_data_root(cwd: &Path) -> Result<PathBuf> {
    use sha2::{Digest, Sha256};
    let cwd = cwd.canonicalize()?;
    let root = cwd
        .ancestors()
        .find(|p| p.join(".git").exists())
        .unwrap_or(&cwd);
    let project = format!("{:x}", Sha256::digest(root.as_os_str().as_encoded_bytes()));
    Ok(env::home_dir()
        .context("home directory unavailable")?
        .join(".loom/code/projects")
        .join(project)
        .join("sessions"))
}

/// Open a forked child session for `--fork`.
fn open_fork_session(_root: &Path, _spec: ForkSpec) -> Result<Session> {
    let parent =
        Session::open_by_id(_root, &_spec.session_id).context("cannot open fork parent session")?;
    let seq = _spec
        .seq
        .unwrap_or_else(|| parent.history.len().saturating_sub(1) as u64);
    let instructions = parent.instructions.clone();
    Ok(fork_session(&parent, seq)
        .context("cannot fork session")?
        .into_session(instructions))
}

#[allow(clippy::too_many_arguments)]
async fn start(
    config: Config,
    prompt: Option<String>,
    skill: Option<loom_code_core::skills::SkillInvocation>,
    resume: bool,
    fork: Option<ForkSpec>,
    mode: RuntimeMode,
    approval: Option<ApprovalChoice>,
    role: Option<Role>,
    child_id: Option<String>,
    parent_session: Option<String>,
) -> Result<u8> {
    let rates = config.rates();
    let model = config.provider.model.clone();
    let key =
        env::var(&config.provider.key_env).context("provider key environment variable missing")?;
    let provider = Provider::new(config.provider).context("invalid provider configuration")?;
    let root = env::current_dir()?;
    let mut session = match fork {
        Some(spec) => open_fork_session(&root, spec)?,
        None => Session::open(&root, resume).context("cannot open session")?,
    };
    session.journal.add_secret(&key);
    drop(key);
    let (events, event_rx) = unbounded_channel();
    let mut agent = AgentLoop::new(
        root.clone(),
        provider,
        session,
        config.limits,
        rates,
        events,
    );
    agent
        .configure_mcp(&config.mcp)
        .await
        .context("MCP discovery failed")?;
    agent.set_mode(mode);
    if let Some(role) = role {
        let child_id = child_id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let parent_id = parent_session.unwrap_or_else(|| agent.session_id().to_owned());
        agent.set_role(SubagentSpec::new(child_id, parent_id, role), root.clone())?;
    }
    if prompt.is_some() || skill.is_some() {
        let prompt = prompt.unwrap_or_default();
        match approval {
            Some(choice) => agent.set_approval(choice),
            None => {
                let (requests, request_rx) = unbounded_channel();
                agent.set_approval_requests(requests);
                spawn_headless_approvals(request_rx);
            }
        }
        let run = async move {
            match skill {
                Some(invocation) => agent.run_skill(invocation, Some(prompt)).await,
                None => agent.run(prompt).await,
            }
        };
        let (outcome, ()) = tokio::join!(run, headless_events(event_rx));
        let outcome = outcome.context("agent run failed")?;
        println!("{}", serde_json::to_string(&outcome)?);
        return Ok(match outcome.stop_reason.as_str() {
            "completed" => 0,
            "budget_exceeded" => 3,
            "policy_denied" => 4,
            "provider_error" => 5,
            _ => 2,
        });
    }

    let (prompts, mut prompt_rx) = unbounded_channel::<String>();
    let (approval_tx, approval_rx) = unbounded_channel();
    agent.set_approval_requests(approval_tx);
    if let Some(choice) = approval {
        agent.set_approval(choice);
    }
    let worker = async {
        while let Some(prompt) = prompt_rx.recv().await {
            if let Some(rest) = prompt.trim().strip_prefix("/skill ") {
                let mut parts = rest.splitn(2, |c: char| c.is_whitespace());
                let name = parts.next().unwrap_or_default();
                let request = parts
                    .next()
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .map(str::to_owned);
                let home = env::var_os("HOME").map(PathBuf::from);
                let invocation = SkillStore::load(&root, home.as_deref())?.invoke(name)?;
                agent
                    .run_skill(invocation, request)
                    .await
                    .context("agent skill run failed")?;
            } else {
                agent.run(prompt).await.context("agent run failed")?;
            }
        }
        Ok(())
    };
    tokio::select! {
        result = loom_code_tui::run(model, prompts, event_rx, approval_rx) => result,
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

    #[test]
    fn approval_lines_accept_only_exact_choices() {
        assert_eq!(choice_from_line(Some("once")), ApprovalChoice::Once);
        assert_eq!(
            choice_from_line(Some(" standing \n")),
            ApprovalChoice::Standing
        );
        assert_eq!(choice_from_line(Some("deny")), ApprovalChoice::Deny);
        assert_eq!(choice_from_line(Some("yes")), ApprovalChoice::Deny);
        assert_eq!(choice_from_line(Some("")), ApprovalChoice::Deny);
        assert_eq!(choice_from_line(None), ApprovalChoice::Deny);
    }

    #[test]
    fn approval_eof_and_invalid_input_deny_without_hanging() {
        let mut input = &b"maybe\nonce\n"[..];
        assert_eq!(resolve_approval(&mut input), ApprovalChoice::Deny);
        assert_eq!(resolve_approval(&mut input), ApprovalChoice::Once);
        assert_eq!(resolve_approval(&mut input), ApprovalChoice::Deny);
    }

    #[test]
    fn role_flags_parse_and_require_child_association() {
        let args = Args::try_parse_from([
            "loom-code",
            "--role",
            "explore",
            "--child-id",
            "child-1",
            "--parent-session",
            "parent-1",
            "-p",
            "inspect",
        ])
        .unwrap();
        assert_eq!(
            parse_role(args.role.as_deref().unwrap()).unwrap(),
            Role::Explore
        );
        assert_eq!(args.child_id.as_deref(), Some("child-1"));
        assert!(Args::try_parse_from(["loom-code", "--child-id", "child-1"]).is_err());
        assert!(parse_role("other").is_err());
    }

    #[test]
    fn headless_events_surface_only_budget_warnings() {
        assert!(is_budget_warning(&Event::Status(
            "Budget warning: 80%".into()
        )));
        assert!(!is_budget_warning(&Event::Status(
            "Requesting model".into()
        )));
        assert!(!is_budget_warning(&Event::Assistant(
            "Budget warning: 80%".into()
        )));
        assert!(!is_budget_warning(&Event::Usage {
            context: 1,
            budget: 80
        }));
    }

    #[test]
    fn fork_spec_parses_id_with_optional_seq() {
        let id = "0b9d6c4e-1f2a-4c3d-9e8f-7a6b5c4d3e2f";
        assert_eq!(
            parse_fork(id).unwrap(),
            ForkSpec {
                session_id: id.into(),
                seq: None
            }
        );
        assert_eq!(
            parse_fork(&format!("{id}@7")).unwrap(),
            ForkSpec {
                session_id: id.into(),
                seq: Some(7)
            }
        );
        for bad in [
            "not-a-uuid",
            "",
            &format!("{id}@"),
            &format!("{id}@x"),
            &format!("{id}@1@2"),
        ] {
            assert!(parse_fork(bad).is_err(), "accepted {bad:?}");
        }
    }

    #[test]
    fn fork_flag_conflicts_with_continue() {
        let id = "0b9d6c4e-1f2a-4c3d-9e8f-7a6b5c4d3e2f";
        let args = Args::try_parse_from(["loom-code", "-p", "task", "--fork", id]).unwrap();
        assert_eq!(args.fork.as_deref(), Some(id));
        assert!(Args::try_parse_from(["loom-code", "--fork", id, "--continue"]).is_err());
    }

    #[test]
    fn prompt_approval_is_accepted_for_headless_runs() {
        let args =
            Args::try_parse_from(["loom-code", "-p", "task", "--approval", "prompt"]).unwrap();
        assert_eq!(args.approval, "prompt");
        assert!(Args::try_parse_from(["loom-code", "--approval", "bogus"]).is_err());
    }
}
