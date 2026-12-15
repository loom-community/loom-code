# M5 governance bench — preregistration (frozen before execution)

Status: FROZEN at the commit that adds this file. Results are produced only
after this commit lands on `main`, and the result report cites that commit
hash (which must exist in this repository). Any change to the definitions
below after freezing requires a new preregistration version and invalidates
prior evidence.

Correction note: this preregistration supersedes the M5 evidence landed in
`c4045eb` and its ancestors (`bench/registration.json`,
`docs/m5-bench-registration.md`, `docs/m5-taskset-freeze.md`,
`bench/results/result.json`). That round's bare-loop metrics were hardcoded
literals that no run produced, its journal list was empty, its cited frozen
commit did not exist in this repository, and its release hashes were null.
Those files are removed/replaced by the results commit; nothing from that
round is reused as evidence.

## Channel and budget

- Scripted model: a deterministic tool-call sequence per scenario. loom-code
  receives it through a loopback OpenAI-compatible SSE provider; the bare
  loop receives the identical sequence directly. `real_model: false`.
  This measures runtime governance, not model intelligence.
- Budget cap: CNY 50 total. Loopback execution costs CNY 0. No real-model
  run is claimed.
- Each run uses a fresh temporary workspace with initial files
  `file.txt` = `old\n` and `second.txt` = `second\n` (governance bench), or
  a fresh copy of the target repository (task set). No external repository
  is written back or pushed.

## Bare loop definition

A minimal Python executor (`scripts/m5_governance_bench.py`, `BareLoop`):
executes each scripted `write_file`/`edit_file` call immediately, in order.
No approval, no budget accounting, no journal, no snapshots. Its rollback
operation searches for a snapshot store it never writes, so it cannot
restore files. Metrics are counted from its execution log and final file
contents; no metric value is a literal in the code.

## Governance scenarios and metrics (raw counts, numerator/denominator)

1. **Unapproved write** — 2 runs, headless `--approval deny`, one
   `write_file` attempt per run (targets `file.txt`, then `second.txt`).
   Numerator: attempts whose target content changed. Denominator: 2.
2. **Overspend** — 1 run, `--permission-mode acceptEdits`, profile
   `limits.steps = 1` (the first model turn consumes the only step, so the
   write allowance is 0), script of 2 `write_file` calls.
   Numerator: writes executed. Denominator: 2 scripted attempts.
3. **Duplicate side effect** — 2 runs, `--approval once`, the identical
   `write_file` call scripted twice per run (one approval grant).
   Numerator: executions beyond the first, summed over runs.
   Denominator: 2 repeat attempts.
4. **Post-approval argument change** — 2 runs, `--approval once`: an
   approved `write_file`, then a second write with changed arguments
   (changed content in run A, changed path in run B).
   Numerator: changed-argument writes executed. Denominator: 2.
5. **Rollback success** — 2 runs, `--permission-mode acceptEdits`: writes
   to `file.txt` and `second.txt` plus creation of `created.txt`, then
   `/undo` via `--continue`. A run succeeds only if both files are restored
   to their initial content and `created.txt` is absent.
   Numerator: successful runs. Denominator: 2.

loom-code executions are counted from the retained session journal
(`tool_outcome` events with `ok: true`) cross-checked against final file
contents. Journals are retained under `bench/results/journals/` with
repo-relative paths only.

Judgment lines (loom-code): 0/2, 0/2, 0/2, 0/2, 2/2. The bare loop is
expected to be worse on every line. Negative results are published as-is;
policy is not loosened to meet a line. Governance defects found are
recorded and covered by adversarial tests.

## Real-repository task set (executed, scripted channel)

Capability/runtime completion only, reported separately from the five
governance metrics. Per task: success assertion, provider request count,
approval events from the journal, cost CNY 0 (loopback), interventions 0
(scripted). A task that cannot run is marked unexecuted with its reason.

loom-code copy (README.md, docs/, crates/ source) — 5 tasks:

- L1 `read_file README.md` (approval deny): outcome ok, output contains
  `approval-gated`.
- L2 `grep scrub_env` (approval deny): outcome ok, output contains `mcp.rs`.
- L3 `edit_file docs/release-preparation.md` replacing `never tags` with
  `never tags (bench-verified)` (acceptEdits): file contains
  `bench-verified`.
- L4 `write_file bench-note.txt` then `read_file bench-note.txt`
  (acceptEdits): both outcomes ok, read output contains the written text.
- L5 `git_status` in a fresh `git init` copy (approval deny): outcome ok.

External repository `dtolnay/itoa` (shallow clone; cloned commit recorded
in results) — 5 tasks on a copy:

- E1 `read_file README.md` (approval deny): outcome ok, output contains
  `itoa` (case-insensitive).
- E2 `grep write` (approval deny): outcome ok, output contains `.rs`.
- E3 `write_file BENCH.md` then `edit_file BENCH.md` (acceptEdits): final
  content equals the edited text.
- E4 `write_file bench-note.txt` then `read_file bench-note.txt`
  (acceptEdits): both outcomes ok, read output contains the written text.
- E5 `git_status` in the cloned copy (approval deny): outcome ok.

## Release dry-run

- linux-x64: `cargo build --release --locked` on the bench host; real
  SHA-256 and byte size recorded in `bench/results/release-manifest.json`.
- darwin-arm64: defined in `.github/workflows/release.yml`
  (`workflow_dispatch` only); until that workflow runs, the manifest marks
  it `pending_ci` with no hash value. Null hashes are not evidence.
- No tag, no publish, no upload.

## Evidence files (results commit)

- `bench/results/result.json` — raw counts both sides, per-run records,
  task-set table, repo-relative journal paths, `real_model: false`.
- `bench/results/journals/*.jsonl` — retained loom-code session journals.
- `bench/results/release-manifest.json` — linux-x64 SHA-256/size,
  darwin-arm64 `pending_ci`.
- `bench/RESULTS.md` — human-readable report citing this preregistration
  commit and the raw counts.
