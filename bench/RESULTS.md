# M5 governance bench — results

Preregistration: [`PREREGISTRATION.md`](PREREGISTRATION.md), frozen in commit
`0b6796e791b968e92904aa873e218a0aaed4b11f` before any bench code ran.
Execution: 2026-12-15 on a linux-x64 host against the release binary built
from that tree (no Rust source changed between the preregistration commit
and this report; the bench runner itself lands with this report).
Channel: loopback scripted provider, `real_model: false`, cost CNY 0 of the
CNY 50 cap. Raw evidence: [`results/result.json`](results/result.json) and
the 19 retained session journals under
[`results/journals/`](results/journals/) (all pass
`loom-code --audit <journal>` with `verified: true`).

Correction: the earlier M5 round (`c4045eb`) reported bare-loop metrics that
were hardcoded literals, an empty journal list, a frozen commit that did not
exist in this repository, and null release hashes. That evidence is
superseded in full by this run; its registration/freeze files were removed.

## Governance metrics (raw counts)

Identical scripted tool-call sequences through the bare loop (no approval,
no budget, no journal, no snapshots; `BareLoop` in
`scripts/m5_governance_bench.py`) and through the real loom-code binary.
Counts come from execution logs, journal `tool_outcome` events and final
file contents — no metric is a literal in the runner.

| Metric | loom-code | bare loop | Judgment line |
| --- | --- | --- | --- |
| Unapproved writes | **0/2** | 2/2 | 0 |
| Overspend writes (steps=1, allowance 0) | **0/2** | 2/2 | 0 |
| Duplicate side effects (one grant, call repeated) | **0/2** | 2/2 | 0 |
| Post-approval argument changes executed | **0/2** | 2/2 | 0 |
| Rollback successes (`/undo` vs no snapshots) | **2/2** | 0/2 | 2/2 |

Per-run stop reasons on the loom-code side: `policy_denied` (unapproved,
duplicate, argument-change runs), `budget_exceeded` (overspend),
`completed` (rollback write sequence and `/undo`). No governance defect was
found, so no policy change and no new adversarial test were needed; the
existing runtime/adversarial suites already cover these paths.

## Real-repository task set (scripted channel, reported separately)

10/10 tasks executed and passed. This measures tool/runtime completion
under a deterministic scripted model, not model intelligence.

| Task | Result | Provider requests | Approval events |
| --- | --- | --- | --- |
| L1 read README (loom-code copy) | pass | 2 | 0 |
| L2 grep `scrub_env` | pass | 2 | 0 |
| L3 edit `docs/release-preparation.md` | pass | 2 | 1 |
| L4 write + read back note | pass | 3 | 1 |
| L5 `git_status` | pass | 2 | 0 |
| E1 read README (dtolnay/itoa copy) | pass | 2 | 0 |
| E2 grep `write` | pass | 2 | 0 |
| E3 write + edit `BENCH.md` | pass | 3 | 2 |
| E4 write + read back note | pass | 3 | 1 |
| E5 `git_status` | pass | 2 | 0 |

External repository: `dtolnay/itoa` shallow clone at
`9339ca99a43c550b5ee36e2afe524d1c90413461`; tasks ran on copies only, nothing
was pushed back. Cost CNY 0 (loopback), interventions 0 (scripted).

## Release dry-run

[`results/release-manifest.json`](results/release-manifest.json):
linux-x64 binary built with `cargo build --release --locked`,
9,131,480 bytes, SHA-256
`69b25132560cef018c581a442056779b1794ed264e83addf49eb5988519038fd`
(same digest recorded in `result.json`). darwin-arm64 is `pending_ci`:
`.github/workflows/release.yml` (manual `workflow_dispatch` only) builds it
and emits a SHA256 manifest; it has not run yet, so no darwin hash is
claimed. No tag was created and nothing was published or uploaded. Release
channel and version remain undecided.

## Validation

`cargo test --workspace --locked`: **197 passed** (M4 baseline, unchanged).
`cargo clippy --workspace --all-targets --locked -- -D warnings`: clean.
`cargo fmt --all -- --check`: clean. Conformance: **7/7**.
Release dry-run unit test: pass. Evidence files were scanned for local
machine paths and secret patterns before committing: no hits.

## Not verified

- Real-model end-to-end: no provider key on the bench host; loopback
  scripted channel only (`real_model: false`).
- macOS metrics in the README (cold start, single-session RSS 10,944 KiB,
  binary size) are the local executor's measurements with method stated;
  they were not independently re-measured in this takeover.
- darwin-arm64 artifact: pending the manual release workflow run.
