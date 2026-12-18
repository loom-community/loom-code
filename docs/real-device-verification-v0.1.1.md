# Real-device verification: v0.1.1

Date: 2026-12-18. Host: local Apple M5 Mac, macOS arm64. No model credential is stored in this document.

## Release acquisition

Downloaded directly from GitHub Release `v0.1.1`:

| Asset | Bytes | SHA-256 | Check |
| --- | ---: | --- | --- |
| `loom-code-darwin-arm64` | 7,703,824 | `d8e07f9c171195e167bf7d7c799ca6f66802e83dc92e89ebe497478b8e4d4d97` | Matches `SHA256SUMS.txt` |
| `loom-code_0.1.1_aarch64.dmg` | 4,081,984 | `82450fdb8515038e9dcaba916b8c0594e60e1d52bc0cffdabb4d49e405848a73` | Matches `SHA256SUMS.txt` |

The downloaded binary was used for all checks below; no local build was substituted.

## Startup and macOS packaging

- `loom-code-darwin-arm64 --version`: `loom-code 0.1.1`, exit 0.
- `loom-code-darwin-arm64 --help`: complete option list, exit 0.
- `xattr -l`: only `com.apple.provenance`; no `com.apple.quarantine` on curl-downloaded assets. No Gatekeeper bypass was performed. Browser-download quarantine behavior was not exercised.
- `hdiutil attach -nobrowse -readonly`: DMG checksums verified and mounted at `/Volumes/loom-code`. This verifies image integrity/mounting, not signed application installation.

## Provider diagnosis

The initial model profile used endpoint `https://llm-scjpc53sd726lstg.cn-beijing.maas.aliyuncs.com/compatible-mode/v1`, model `deepseek-v4.1-flash`, and an environment-only key. A minimal `POST /chat/completions` returned HTTP 403 with provider error type/code `access_denied` and message `Model access denied`. The same key and endpoint could access `GET /models` with HTTP 200; the returned list contained 197 models, including `deepseek-v4.1-flash-1214` but not the exact `deepseek-v4.1-flash` identifier. The root cause was the stale model name, not a missing key or endpoint failure.

## Real-model end-to-end task (corrected model ID)

The profile was corrected only in a temporary file to model `deepseek-v4.1-flash-1214`; the Release binary and product source were unchanged. The API key remained only in the process environment.

A fresh temporary git repository contained a failing Rust test: `add` used subtraction while `adds_numbers` expected `add(2, 3) == 5`.

### Successful approved path

Session: `643b6157-97e3-4bcf-af17-c61bd67a48db`.

1. Real model read `src/lib.rs`, checked repository state, and reproduced the failing test.
2. Model proposed `edit_file` changing `a - b` to `a + b`.
3. The Release binary requested approval; the prompt was answered `once`. The edit landed on disk.
4. Model invoked `run_command ["cargo", "test"]`; the test passed (`1 passed`, doc-tests 0).
5. `--continue -p /undo` returned `rollback completed`; the file was restored to `a - b`, and `git diff` was clean.
6. Release binary `--audit` reported `verified: true`, 57 events, and a valid last hash.

Journal counts: 5 model turns, 5 tool intents/outcomes, 2 approval pending/resolved pairs, 1 rollback started/completed pair. Sum of recorded model usage: 8,214 input tokens and 513 output tokens. No price table was configured, so no cost was invented.

### Rejected write path

Session: `edfcd05b-f002-45f7-985b-d6a87f786bc6`.

The real model requested `write_file` for `rejected.txt`; the Release binary was run with `--approval deny` and returned exit code 4, `stop_reason: policy_denied`, `detail: write_file`. The file was not created. Its journal audit reported `verified: true`, 16 events, and one approval pending/resolved pair with decision Deny.

Sanitized journal evidence copies:

- [`docs/evidence/643b6157-97e3-4bcf-af17-c61bd67a48db.journal.jsonl`](evidence/643b6157-97e3-4bcf-af17-c61bd67a48db.journal.jsonl)
- [`docs/evidence/edfcd05b-f002-45f7-985b-d6a87f786bc6.journal.jsonl`](evidence/edfcd05b-f002-45f7-985b-d6a87f786bc6.journal.jsonl)

The copies redact local paths. Their bytes are therefore not the original hash-chain bytes; the `verified: true` results above refer to the original on-host journals. No key material appears in the evidence copies.

## TUI probe

The Release binary reached profile/credential validation when invoked without a terminal. With a valid temporary profile and environment key, non-terminal invocation returned `Device not configured (os error 6)`. Physical-terminal key handling remains unverified.

## Local gates and disposition

- `cargo fmt --all -- --check`: passed.
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: passed.
- `cargo test --locked --workspace`: 198 passed, 0 failed.
- Evidence-only commit pushed to `main`: `ee6081ae32ca4f2019e880818a9d8e6940e5bab0`.
- No tag, new Release, or cargo publish was performed.

## Remaining unverified items

- Browser-download quarantine/manual Gatekeeper approval.
- Physical-terminal TUI interaction.
- Windows/Linux installation and runtime on corresponding physical machines.
- Signing/notarization: artifacts remain unsigned and unnotarized.
