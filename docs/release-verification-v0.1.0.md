# Release verification v0.1.0 — install + real-model end-to-end

Date: 2026-12-15. Host: Apple M5 (Mac17,3), macOS 27.2 arm64. All model calls below used the real Alibaba Cloud MaaS endpoint; no loopback substitution.

## 1. Release install verification (user path)

Downloaded from GitHub Release `v0.1.0` (not a local build):

| Item | Value |
| --- | --- |
| Binary URL | `https://github.com/loom-community/loom-code/releases/download/v0.1.0/loom-code-darwin-arm64` |
| Checksums URL | `https://github.com/loom-community/loom-code/releases/download/v0.1.0/SHA256SUMS.txt` |
| Bytes | 7,703,792 |
| SHA-256 | `aad545ee92df7473bb2336325c5ac471626f7868f91ded96122098164eb9c12c` |
| `shasum -a 256 -c` | `loom-code-darwin-arm64: OK` (matches SHA256SUMS.txt) |

Gatekeeper: `xattr -l` shows only `com.apple.provenance`; **no `com.apple.quarantine` attribute** was present on the curl-downloaded file, so no Gatekeeper prompt or manual approval was needed. No bypass (`spctl`/`xattr -d`) was performed.

- `./loom-code-darwin-arm64 --version` → `loom-code 0.1.0`, exit 0.
- `./loom-code-darwin-arm64 --help` → full option list, exit 0.

## 2. Real-model end-to-end task (Release binary)

- Provider: Alibaba Cloud MaaS compatible-mode endpoint, model `deepseek-v4.1-flash`.
- API key injected only via the `LOOM_MAAS_KEY` process environment variable; never written to profile, journal, evidence, or commits. Profile stores only `key_env`.
- Workspace: fresh temporary git repository (`mktemp -d`, `git init`, seeded commit) containing a minimal crate `release-verify-demo` whose `add(a, b)` returned `a - b`, with failing test `adds_numbers` asserting `add(2, 3) == 5`. Baseline `cargo test` confirmed FAILED before the run.
- Session id: `ca94e1f3-ee70-4fa7-b42e-f45e17d6ae5c` (same session across all steps via `--continue`).
- Approval mode: `--approval prompt`, answers piped as explicit `once` lines (real approval path; approved args hash = executed args hash, recorded in journal).

### Steps and results

1. **Locate** — prompt asked the model to read `src/lib.rs` and find why `adds_numbers` fails. Model used `read_file`/`git_diff`, correctly identified `a - b` as the root cause.
2. **Approved write** — model called `edit_file` changing `a - b` → `a + b`; approval prompt answered `once`; `approval_pending`/`approval_resolved`/`tool_intent` recorded with matching `args_hash`; file changed on disk.
3. **Test verification** — first attempt was honestly blocked: `run_command ["cargo","test"]` returned `trusted cargo executable unavailable` because this host had no cargo at the trusted candidate paths (`~/.cargo/bin` etc.; toolchain lived only under `~/.rustup/toolchains/...`). After creating standard `~/.cargo/bin/{cargo,rustc,rustdoc}` symlinks to the installed toolchain (environment setup, not a product change), the model re-ran `cargo test` under macOS Seatbelt: unit test `1 passed`, doc-tests `0 passed`, **exit code 0**. An intermediate run with rustdoc missing failed the doc-test harness; this was reported by the model as an environment failure, not masked. `["cargo","test","--offline"]` and `["cargo","test","--lib"]` were refused by the MVP allowlist — recorded as designed.
4. **Rollback** — `--continue --approval deny -p '/undo'` → `rollback completed`; `src/lib.rs` verified restored to `a - b` on disk.
5. **Journal audit** — Release binary `--audit` on the session journal: `verified: true`, 143 events, last hash `e6c6c69bae5c9291670f291e01ac2a5f94a5f54dacb7231223999f9e8f1fb475`.

### Counts

- Runs: 4 (`run_started`/`run_finished` ×4), all `completed`.
- Model turns: 13; tool intents/outcomes: 13 each.
- Approvals: 6 pending / 6 resolved, all `Once approved`; no standing grants.
- Rollback: 1 started / 1 completed.
- Tokens (sum of `model_completed.usage`): input 56,761; output 3,741.
- Cost: not estimated — no pricing configured for this MaaS deployment; tokens reported instead of inventing a rate.

### Evidence

- Sanitized journal copy: [`docs/evidence/release-v0.1.0-maas-task.jsonl`](evidence/release-v0.1.0-maas-task.jsonl). Local absolute paths (`/Users/<name>`, temp dir) were redacted **after** the audit above ran on the original; redaction changes event bytes, so the hash chain of the *sanitized copy* does not re-verify — the `verified: true` result and last hash refer to the original on-host journal. No key material appears in either copy.

## 3. Workspace gates

- `cargo test --locked --workspace`: 198 passed, 0 failed (baseline 197 met).
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: clean.
- CI on the evidence commit: see Actions for `main`.

## 4. Unverified / negative items

- linux-x64 Release binary downloaded checksum listed in SHA256SUMS.txt but not executed on this macOS host.
- Gatekeeper behavior for browser-downloaded (quarantined) copies was not exercised; curl downloads carry no quarantine attribute.
- `run_command` cargo allowlist requires a trusted cargo at fixed paths; hosts with toolchain-only installs need `~/.cargo/bin` links (observed above, reported as-is).
- No new tag, no new Release, no `cargo publish` performed.
