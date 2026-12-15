# loom-code · M5 preview

A Rust coding assistant with approval-gated write tools. `loom-code-core` owns the model/tool loop, policy, budget and session journal. `loom-code-tui` renders core events using ratatui and crossterm. `loom-code` connects both or prints a single JSON result in headless mode. The workspace uses Rust 2024 and is licensed under [Apache-2.0](LICENSE).

## Run

Build with `cargo build --release --locked`. Save a trusted JSON profile outside the project at `~/.loom/code/profile.json` or pass `--profile FILE`. Example for a sub2api gateway (replace the example host and model with those of your deployment):

```json
{
  "provider": {
    "base_url": "https://sub2api.example.org/v1",
    "model": "your-chat-model",
    "key_env": "SUB2API_KEY",
    "headers": {"User-Agent": "loom-code/0.1"}
  },
  "limits": {
    "steps": 32, "tokens": 60000, "wall_s": 120,
    "per_tool": {"read_file": 12, "grep": 4}
  }
}
```

Inject the credential into the named environment variable through your secret manager. Keep credentials out of headers, files and command arguments. The endpoint must accept OpenAI chat completions with streamed tool calls and usage reporting. File contents, prompts and project instructions may be sent to this endpoint. Only use trusted projects and providers.

```sh
target/release/loom-code --version
target/release/loom-code -p 'Which tests cover the journal?'
target/release/loom-code --continue -p 'Explain the first one.'
target/release/loom-code
target/release/loom-code --audit "$JOURNAL_FILE"
```

In the TUI, Enter submits, Ctrl+J or Alt+Enter inserts a newline, Up/Down at the input boundaries recalls history, PgUp/PgDn scrolls and Esc or Ctrl+C exits.

Headless output includes `session_id`, `stop_reason`, `answer` and `detail`. Exit codes are 0 for completion, 2 for usage/configuration or local failure, 3 for budget exhaustion, 4 for a denied call and 5 for provider failure. Three consecutive empty responses, HTTP 429 or 502 end the request.

## M2 write contract and limits

* `edit_file` replaces exactly one literal occurrence; `write_file` requires `overwrite: true` for existing files; `apply_patch` accepts only full-file, single-hunk unified diffs with accurate line counts (no rename, binary, partial hunks or new files). Paths are relative; sensitive names, traversal and symlinks are refused. Snapshots are stored by SHA-256 under the private session directory. `/undo` reconstructs and restores the most recent complete write sequence across `--continue` when outputs have not changed; it does not revert git commits or commands.
* The default permission mode asks in the TUI (`y` allow once, `s` standing for the exact same argument hash, `n` reject; timeouts deny); headless mode rejects writes unless `--approval once` or `--approval standing` is explicitly set on a **trusted invocation**. Headless approval is process-wide authorization, not an interactive confirmation. `--permission-mode acceptEdits` auto-allows file edits, not commands or commits; `plan` rejects all writes and logs a denied intent; `autonomous` permits only approved writes in an independent validated linked worktree; primary workspaces and unsupported sandbox environments remain denied. The TUI accepts `/mode plan` or `/mode default` between tasks. Standing grants are keyed to exact tool name and canonical JSON argument hash, not a broad tool class.
* `run_command` invokes argv directly (no shell) with a scrubbed environment, project-confined cwd, 30-second maximum and 64-KiB output caps; only `echo`, `cargo test`, and read-only `git status/diff/log` are allowed in this MVP. macOS uses Seatbelt when available; Linux reports bubblewrap/Landlock availability and explicitly records a degraded state when neither is available. A tool's spawned process is not treated as a security boundary. Do not approve commands in untrusted workspaces. `git_commit` uses only the current git index, validates a one-line message and never pushes.
* Approval is checked before dispatch and the exact digest is recorded in `approval_pending`, `approval_resolved` and `tool_intent`. Budgets are checked before each tool; once usage reaches 100%, no further tools execute. Journal redaction is best effort, not a guarantee against arbitrary secrets in tool arguments or source text. Git hooks are not executed by libgit2.

## Read tools

* `read_file` accepts a relative `path` and optional inclusive `start_line`/`end_line` (one-based). `glob` and `grep` take `pattern`. `git_status`, `git_diff` (optional `staged`) and `git_log` (optional `limit`) use libgit2. Results carry `ok`, `output`, `error` and `truncated`. Sensitive names including `.env` files are blocked. Filename filters and journal redaction cannot identify every secret in ordinary source files.
* Arguments are validated before policy. A tool intent with a canonical argument digest precedes dispatch. Independent reads run concurrently. M3 provides `explore`, `implementer`, and `reviewer` child roles: explore/reviewer are read-only, implementer requires an independent linked worktree and escalates writes to the parent. M4 adds project/user `SKILL.md` discovery with explicit invocation, MCP stdio/HTTP discovery and effect-ranked approval, and a localhost token-authenticated read-only Studio view.
* Each prompt starts a new budget. A model turn and each tool dispatch reserve a step. Usage is settled after each response. For USD accounting set top-level `input_usd_per_million` and `output_usd_per_million` to your provider's prices and `limits.cost` to the USD cap. Without pricing, reported cost defaults to zero. An explicit limits object leaves unspecified dimensions unbounded. The UI warns at 80%. A request in flight can exceed token or cost limits. Wall time and the 30-second tool timeout are best effort. Blocking reads already in progress can finish in the background.
* Sessions live under `~/.loom/code/projects/<path-hash>/sessions/<id>/` with `meta.json` and `journal.jsonl`. Hierarchical `AGENTS.md` instructions take precedence over a sibling `CLAUDE.md`. `--continue` verifies the journal and restores completed exchanges. `--fork SESSION[@SEQ]` creates an isolated child journal at an inclusive verified sequence and does not inherit standing approvals. `--audit` verifies without calling a provider. Checkpoints retain summaries, pending approval bindings, changed files and remaining budget for replay. Chain fields live in event `data` to respect the closed upstream schema. The chain checks internal consistency. Without an external trusted digest it cannot attest authenticity or detect every truncation. Protect journals as private project data.

## Performance

Measured on 2026-12-14 at `a0418da` on an Apple M5 (Mac17,3, 16 GiB RAM, macOS 27.2 arm64). Built with Rust 1.99.1 using `cargo build --release --locked` (thin LTO, one codegen unit, `strip = true`).

| Metric | Result | Method |
| --- | --- | --- |
| Fresh-process startup | **14 ms median** | Bash `time target/release/loom-code --version` measured elapsed time for five consecutive launches. The samples in order were 893, 12, 12, 14 and 23 ms. OS caches were left intact. |
| Single-session RSS | **10,528 KiB (10.28 MiB)** | Launched `target/release/loom-code --profile "$PROFILE" -p ping` with a local mock provider. Sampled `ps -o pid=,rss=,comm= -p "$PID"` for the CLI after the server received the first request and before it replied. This is a point-in-time reading. |
| Stripped release binary | **6.0M (6,317,344 bytes)** | `ls -lh target/release/loom-code` and `stat -f %z target/release/loom-code` |

Linux M2 measurement (2026-12-14, Linux 5.15.0-171-generic x86_64, Rust 1.100.1, `CARGO_BUILD_JOBS=2 cargo build --release --locked`, thin LTO, one codegen unit, strip enabled; OS cache warm):

| Metric | Result | Method |
| --- | --- | --- |
| Fresh-process `--version` | **1.07 ms median** | Python `time.perf_counter_ns()` over 9 subprocess launches: 1.51, 1.07, 1.11, 0.96, 1.02, 1.43, 1.06, 0.96, 1.33 ms. Not a cache-flushed boot. |
| Agent RSS | **7,628 kB (~7.45 MiB)** | `/proc/<pid>/status` `VmRSS`, sampled when a temporary loopback provider accepted the first request and held the connection. Single point-in-time observation. |
| Stripped binary | **8,558,296 bytes (8.2 MiB)** | `stat` and `ls -lh target/release/loom-code`. |

macOS M4 remeasurement (2026-12-14, Apple M5 Mac17,3, 16 GiB RAM, macOS 27.2 arm64, Rust 1.99.1, `cargo build --release --locked`, thin LTO, one codegen unit, `strip = true`):

| Metric | Result | Method |
| --- | --- | --- |
| Fresh-process `--version` | **9.97 ms median** | Python `time.perf_counter()` over five launches on this release build. Samples were 375.90, 12.58, 9.97, 9.32 and 9.57 ms. OS caches were left intact. |
| Single-process RSS | **6,640 KiB (6.48 MiB)** | M4 macOS direct `/usr/bin/time -l target/release/loom-code --version` measurement; this is the version-process maximum RSS, not a provider-backed session RSS. |
| Stripped binary | **6.6M (6,888,288 bytes)** | `stat -f %z target/release/loom-code` after the current M4 release build. |

The M3 equivalent-model E2E used `python3 target/m3bridge.py` with a loopback provider and no provider credential. It completed parent kickoff, explore research, implementer worktree editing, reviewer inspection, parent approval and merge. The retained `target/m3-live/summary.json` reports `all_passed: true`, verified parent/child journal replay, child budget allocation/settlement/release, rejected role writes and self-approval, linked-worktree validation, checkpoint binding validation, and tamper rejection. The child journal replay lists explore, implementer and reviewer child IDs with their parent session. This is an equivalent channel because no `SUB2API_KEY` or `LOOM_MAAS_KEY` was available, so real model E2E remains unverified.

M4 validation (2026-12-14 rework) reports **197 workspace tests passed**, strict Clippy with `-D warnings` passed, and conformance **7/7** passed. `target/m4-live/summary.json` records loopback Skills/MCP/Studio evidence; no external provider key was available for that run.

M5 macOS remeasurement (2026-12-15, Apple M5, macOS 27.2 arm64, Rust 1.99.1, latest release binary; executor-measured with the methods below, not independently re-measured in the M5 takeover):

| Metric | Result | Method |
| --- | --- | --- |
| Fresh-process `--version` | **12.87 ms median** | Python `time.perf_counter()` over five launches; samples 12.18, 11.87, 13.74, 13.68 and 12.87 ms. |
| Single-session RSS | **10,944 KiB (10.69 MiB)** | Local mock OpenAI-compatible SSE provider; sampled with `ps -o rss= -p PID` after the first provider request arrived and before process exit. |
| Stripped binary | **6,888,288 bytes (6.6 MiB)** | `stat -f %z target/release/loom-code`. |

M5 governance bench (2026-12-15, loopback scripted provider, `real_model: false`, CNY 0 of the CNY 50 cap) ran only after the preregistration in [`bench/PREREGISTRATION.md`](bench/PREREGISTRATION.md) was frozen in commit `0b6796e`. The identical scripted tool-call sequences ran through a bare loop (no approval, no budget, no journal, no snapshots) and through the real binary; counts come from execution logs, journal outcomes and final file contents. Raw counts — loom-code vs bare loop: unapproved writes **0/2 vs 2/2**, overspend writes **0/2 vs 2/2**, duplicate side effects **0/2 vs 2/2**, post-approval argument changes executed **0/2 vs 2/2**, rollback successes **2/2 vs 0/2**. A 10-task scripted set on loom-code and `dtolnay/itoa` copies passed 10/10. Evidence: [`bench/RESULTS.md`](bench/RESULTS.md), [`bench/results/result.json`](bench/results/result.json), retained journals in [`bench/results/journals/`](bench/results/journals/). This supersedes the earlier M5 round (`c4045eb`), whose bare-loop metrics were hardcoded and whose cited frozen commit did not exist; that evidence was withdrawn. Release dry-run: linux-x64 built locally (9,131,480 bytes, SHA-256 in [`bench/results/release-manifest.json`](bench/results/release-manifest.json)), darwin-arm64 `pending_ci` via the manual release workflow; no tag, nothing published. **Isolation note: the local sandbox is not a security boundary; `autonomous` mode is permitted only in an independent validated linked worktree.**

## Verify

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo test --locked -p loom-code-core --test conformance -- --nocapture
```

The offline integration suite uses a temporary home and loopback HTTP server. The [vendored vectors](THIRD_PARTY_NOTICES.md) pin LOOM `lane/spec` at `408dc5ed83b5ddefefcf8196d1ebce0127c4b01e`. Golden journal actions are data for validation only. No action in a fixture is executed.
