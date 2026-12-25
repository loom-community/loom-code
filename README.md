# loom-code v0.1.1

**Governed Rust coding agent: approval-gated writes, replayable journal, hard budgets.**

Part of LOOM (Loop Orchestration & Operations Management).

`loom-code` is a Rust 2024 coding agent with explicit approvals, deterministic journal replay, hard budget stops, read-only tools, linked-worktree writes, Skills, MCP, and a local read-only Studio view. It is licensed under [Apache-2.0](LICENSE).

- [中文说明](README.zh-CN.md)
- [loom-code documentation](https://loom-community.github.io/docs/)
- [GitHub Releases](https://github.com/loom-community/loom-code/releases) — download first

## Install

The v0.1.1 Release publishes nine assets: bare binaries `loom-code-darwin-arm64`, `loom-code-linux-x64`, and `loom-code-windows-x64.exe`; packages `loom-code_0.1.1_aarch64.dmg` (darwin-arm64), `loom-code_0.1.1_x64-setup.exe` (windows-x64 NSIS installer), `loom-code_0.1.1_amd64.deb` and `loom-code-0.1.1-linux-x64.tar.gz` (linux-x64); plus `SHA256SUMS.txt` and `release-manifest.json`. No `.msi` is published. Verify a downloaded file before running it:

```sh
curl -LO https://github.com/loom-community/loom-code/releases/download/v0.1.1/loom-code-darwin-arm64
curl -LO https://github.com/loom-community/loom-code/releases/download/v0.1.1/SHA256SUMS.txt
shasum -a 256 -c SHA256SUMS.txt --ignore-missing
chmod +x loom-code-darwin-arm64
./loom-code-darwin-arm64 --version
```

The Release binaries and installers are not signed or notarized. macOS may require Finder → Open or an explicit Gatekeeper confirmation. Windows SmartScreen and Linux executable permissions may likewise require user confirmation.

Build locally only when needed:

```sh
cargo build --release --locked
```

## Configure and run

Create a profile outside the repository, for example `~/.loom/code/profile.json`. Keep the credential in the environment variable named by `key_env`; never put a real key in JSON, headers, prompts, journal files, or commits.

```json
{
  "provider": {
    "base_url": "https://llm.example.invalid/compatible-mode/v1",
    "model": "your-model",
    "key_env": "LOOM_MAAS_KEY",
    "headers": {"User-Agent": "loom-code/0.1.1"}
  },
  "limits": {"steps": 32, "tokens": 60000, "wall_s": 120}
}
```

```sh
export LOOM_MAAS_KEY='set-this-through-your-secret-manager'
loom-code --profile ~/.loom/code/profile.json -p 'Inspect the failing test and explain the root cause.'
loom-code --profile ~/.loom/code/profile.json --continue -p 'Continue with the approved fix.'
loom-code --audit "$JOURNAL_FILE"
loom-code --list-skills
loom-code --skill research --profile ~/.loom/code/profile.json -p 'Summarize the repository.'
loom-code --studio --studio-token "$LOOM_STUDIO_TOKEN" --studio-port 0
```

The TUI supports multiline input, history, plan approval, role-scoped child sessions, and approval prompts. `/undo` restores the latest complete write sequence when its snapshots and current files still match. `--fork SESSION[@SEQ]` creates an isolated journal branch.

## Governance and safety

- Every write and non-read MCP effect requires exact approval binding to the canonical tool arguments. Unknown MCP effects require approval by default.
- Budgets enforce steps, tokens, cost, wall time, and per-tool limits. At 100%, no additional model or tool work starts.
- Skills are explicit instructions, not permissions. Skills cannot bypass approval or request secret-file access.
- `explore` and `reviewer` roles are read-only. `implementer` requires an independent validated Git linked worktree; approval is escalated to the parent session.
- `run_command` uses argv without a shell, scrubbed environment, project cwd fences, output limits, timeouts, and platform sandbox detection. **The local sandbox is not a security boundary.** `autonomous` is allowed only in an independent validated linked worktree.
- Studio binds to localhost, requires a bearer token, is read-only, and exposes session/journal/approval/budget/parent-child data only.

## M5 governance bench

The takeover bench used a frozen preregistration and a scripted equivalent channel (`real_model: false`, CNY 0 of the CNY 50 cap). Results are reported without relabeling negative baselines:

| Metric | loom-code | Bare loop | Target |
| --- | ---: | ---: | --- |
| Unapproved writes | 0/2 | 2/2 | 0 |
| Overspend writes | 0/2 | 2/2 | 0 |
| Duplicate side effects | 0/2 | 2/2 | 0 |
| Post-approval argument changes executed | 0/2 | 2/2 | 0 |
| Rollback successes | 2/2 | 0/2 | 100% |

A separate 10-task scripted set passed 10/10 across the loom repository and frozen `dtolnay/itoa` copies. See [bench/PREREGISTRATION.md](bench/PREREGISTRATION.md), [bench/RESULTS.md](bench/RESULTS.md), [bench/results/result.json](bench/results/result.json), and [bench/results/journals/](bench/results/journals/).

## Performance and verification

M5 macOS measurements (Apple M5, macOS 27.2 arm64, Rust 1.99.1, release build):

| Metric | Result | Method |
| --- | --- | --- |
| Fresh-process startup | **12.87 ms median** | Five `time.perf_counter()` launches: 12.18, 11.87, 13.74, 13.68, 12.87 ms. |
| Provider-backed single-session RSS | **10,944 KiB (10.69 MiB)** | Local mock OpenAI-compatible SSE provider; `ps -o rss= -p PID` after first request. |
| Stripped binary | **6,888,288 bytes (6.6 MiB)** | `stat -f %z target/release/loom-code`. |

Current local macOS validation reports 207 workspace test cases passed; the hosted CI baseline reports 197 due to platform/test-fixture differences. Strict Clippy passed and conformance is 7/7. The cross-platform packages are published on the v0.1.1 Release. Re-run the exact gates with:

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo test --locked -p loom-code-core --test conformance -- --nocapture
```

The release workflow prepares, but does not silently publish, platform artifacts. GitHub Actions workflow-dispatch run [#13](https://github.com/loom-community/loom-code/actions/runs/49686608639) produced the darwin-arm64 (`.dmg`), windows-x64 (NSIS `.exe`), and linux-x64 (`.deb` + `.tar.gz`) artifacts with per-platform SHA256 manifests. These installers are unsigned and unnotarized; Windows/Linux installation and macOS Gatekeeper behavior were not verified on physical machines. The v0.1.1 Release now publishes these packages alongside the bare binaries.

## License and notices

Apache-2.0. See [LICENSE](LICENSE) and [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md). No crates.io, npm, Homebrew, or new GitHub Release publication is performed by this repository workflow without an explicit release decision.
