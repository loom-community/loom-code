# loom-code · M1

A read-only Rust coding assistant. `loom-core` owns the model/tool loop, policy, budget and session journal. `loom-tui` renders core events using ratatui and crossterm. `loom-code` connects both or prints a single JSON result in headless mode. The workspace uses Rust 2024 and is licensed under [Apache-2.0](LICENSE).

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

## Read-only contract

* `read_file` accepts a relative `path` and optional inclusive `start_line`/`end_line` (one-based). `glob` and `grep` take `pattern`. `git_status`, `git_diff` (optional `staged`) and `git_log` (optional `limit`) use libgit2. Results carry `ok`, `output`, `error` and `truncated`. Sensitive names including `.env` files are blocked. Filename filters and journal redaction cannot identify every secret in ordinary source files.
* Arguments are validated before `explore` policy. A tool intent with a canonical argument digest precedes dispatch. Independent reads run concurrently. There are no shell or write tools, approval prompts, subagents or MCP support.
* Each prompt starts a new budget. A model turn and each tool dispatch reserve a step. Usage is settled after each response. For USD accounting set top-level `input_usd_per_million` and `output_usd_per_million` to your provider's prices and `limits.cost` to the USD cap. Without pricing, reported cost defaults to zero. An explicit limits object leaves unspecified dimensions unbounded. The UI warns at 80%. A request in flight can exceed token or cost limits. Wall time and the 30-second tool timeout are best effort. Blocking reads already in progress can finish in the background.
* Sessions live under `~/.loom/code/projects/<path-hash>/sessions/<id>/` with `meta.json` and `journal.jsonl`. Hierarchical `AGENTS.md` instructions take precedence over a sibling `CLAUDE.md`. `--continue` verifies the journal and restores completed exchanges. `--audit` verifies without calling a provider. Chain fields live in event `data` to respect the closed upstream schema. The chain checks internal consistency. Without an external trusted digest it cannot attest authenticity or detect every truncation. Protect journals as private project data.

## Performance

Measured on 2026-12-14 at `a0418da` on an Apple M5 (Mac17,3, 16 GiB RAM, macOS 27.2 arm64). Built with Rust 1.99.1 using `cargo build --release --locked` (thin LTO, one codegen unit, `strip = true`).

| Metric | Result | Method |
| --- | --- | --- |
| Fresh-process startup | **14 ms median** | Bash `time target/release/loom-code --version` measured elapsed time for five consecutive launches. The samples in order were 893, 12, 12, 14 and 23 ms. OS caches were left intact. |
| Single-session RSS | **10,528 KiB (10.28 MiB)** | Launched `target/release/loom-code --profile "$PROFILE" -p ping` with a local mock provider. Sampled `ps -o pid=,rss=,comm= -p "$PID"` for the CLI after the server received the first request and before it replied. This is a point-in-time reading. |
| Stripped release binary | **6.0M (6,317,344 bytes)** | `ls -lh target/release/loom-code` and `stat -f %z target/release/loom-code` |

## Verify

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo test --locked -p loom-core --test conformance -- --nocapture
```

The offline integration suite uses a temporary home and loopback HTTP server. The [vendored vectors](THIRD_PARTY_NOTICES.md) pin LOOM `lane/spec` at `408dc5ed83b5ddefefcf8196d1ebce0127c4b01e`. Golden journal actions are data for validation only. No action in a fixture is executed.
