# loom-code completion plan — 2026-12-23

## Scope and evidence

This plan covers unfinished behavior with direct repository evidence. It does
not treat the unchecked historical M3 checklist as proof by itself: the current
source and tests are the authority. No sibling repository is in scope. No
commit, push, PR, merge, tag, or publication is planned.

Repository inspected: `README.md`, `README.zh-CN.md`, crate READMEs,
`docs/superpowers/plans/`, `docs/superpowers/specs/`, release/verification
documents, all Rust integration tests, CLI/TUI/headless tests, and release
scripts. There is no `AGENTS.md`, `CONTRIBUTING`, or `TODO` file in this
checkout. `gh issue list --state open` and `gh pr list --state open` returned
empty lists. The latest observed CI run
`https://github.com/loom-community/loom-code/actions/runs/50272433794`
succeeded on `main` at `5c5f4f6587d8f17f610fac5beadcb0da5cfb6f16`.

Environment: macOS 27.2 arm64, Rust/Cargo 1.98.1. The worker's initial `PATH`
did not include Cargo. `~/.cargo/bin` exposes Cargo/rustc/rustdoc but not
Clippy/rustfmt; the installed toolchain's `bin` directory contains all four.
Commands therefore use
`PATH="$HOME/.rustup/toolchains/stable-aarch64-apple-darwin/bin:$PATH"`.
The initial bare `cargo` checks failed with exit 127; the initial
`~/.cargo/bin`-only Clippy/fmt checks failed with exit 101 because those
subcommands were not on that PATH. Direct-toolchain `cargo fmt --all -- --check`
passed. Build/test/Clippy baseline results will be appended after execution.

## 1. Enforce MCP mode boundaries and complete approval audit

### Goal

Make runtime MCP calls obey the same plan/autonomous restrictions and exact
approval audit semantics as built-in mutations, without changing read-only MCP
behavior.

### Evidence

- `docs/superpowers/specs/2026-12-14-m3-design.md:10` requires plan mode to be
  read-only; `README.md` requires every non-read MCP effect to be
  approval-gated and autonomous writes to require an independent linked
  worktree.
- `crates/core/src/loop_state.rs:630` rejects plan-mode built-in mutations,
  but the MCP branch at `crates/core/src/loop_state.rs:816` does not check the
  runtime mode.
- The MCP branch records `approval_resolved` and `tool_intent`, but no matching
  `approval_pending`; a standing choice is not retained as an exact reusable
  grant.
- Existing M4 tests cover descriptor classification, environment scrubbing,
  and transport failure, but not runtime mode/audit integration.

### Steps

1. Add loopback CLI/Core regression tests for a non-read MCP tool in plan and
   autonomous modes, proving no `tools/call` reaches the server.
2. Add a default-mode approval test proving matching pending/resolved hashes
   and exact standing reuse; changed arguments must not reuse the grant.
3. Reject non-read MCP effects in plan mode and autonomous mode before calling
   the transport. Keep read effects usable in plan mode.
4. Emit `approval_pending` before resolving MCP approval, retain only exact
   `(tool, canonical-args-hash)` standing grants, and record standing reuse.
5. Run the new tests, then the full workspace and conformance gates.

### Acceptance

- Plan/autonomous non-read MCP calls stop with `policy_denied` and zero remote
  tool calls.
- Default-mode approved MCP calls have matching pending/resolved/intent hashes.
- Standing reuse is exact; changed arguments require a new decision.
- Read-only MCP discovery/calls and existing M4 adversarial tests still pass.

### Risks

- Over-restricting autonomous mode could break a legitimate read tool; tests
  must distinguish `Effect::Read` from write/external/unknown effects.
- Approval event ordering must remain fail-closed on timeout/denial.

## 2. Populate checkpoint state from the live loop

### Goal

Ensure checkpoint summaries contain the files actually modified and approvals
actually still pending, as required by the M3 design.

### Evidence

- `docs/superpowers/specs/2026-12-14-m3-design.md:13` requires modified files,
  pending approvals, remaining budget, and a binding hash.
- `crates/core/src/loop_state.rs:50` maintains `modified_files`, but no source
  path ever adds to it; `maybe_checkpoint` therefore always receives an empty
  file list.
- `crates/core/src/loop_state.rs:799` removes pending approvals by argument
  hash after execution rather than by approval id after resolution, which can
  remove a different pending approval with the same hash and leaves resolved
  approvals pending during execution.
- Existing checkpoint tests exercise the pure checkpoint API, not live loop
  state after a write.

### Steps

1. Add an integration regression that performs an approved write with a
   modified-file checkpoint threshold and inspects the verified journal.
2. Record successful snapshot paths in `modified_files`, deduplicated in first
   modification order.
3. Remove the exact pending approval id immediately after its resolution is
   journaled, including denial/reuse paths.
4. Verify checkpoint replay contains the modified path and no resolved pending
   approval; rerun checkpoint and rollback tests.

### Acceptance

- A successful write produces a checkpoint whose `modified_files` includes the
  written path.
- Resolved approvals do not remain in later checkpoint summaries.
- Snapshot/undo behavior and journal hash verification remain unchanged.

### Risks

- Failed writes must not be reported as modified. Use returned snapshots, not
  requested paths, as the source of truth.
- Duplicate writes must not inflate checkpoint thresholds.

## 3. Prevent plan deviation from bypassing a standing grant

### Goal

An out-of-plan path must obtain a fresh exact approval even when the same tool
and arguments previously received a standing grant.

### Evidence

- `docs/superpowers/specs/2026-12-14-m3-design.md:10` requires a new pending
  approval for writes outside the approved plan.
- `crates/core/src/loop_state.rs:691` journals `plan_deviation` with
  `decision: deny`, but execution continues into the normal standing-grant
  reuse branch at line 723.
- `crates/core/tests/m3_adversarial.rs` tests only `Plan::check_path`, not the
  runtime grant interaction.

### Steps

1. Add a runtime regression: approve a plan, establish a standing grant for an
   out-of-plan path, then repeat the exact call and require a fresh decision.
2. On plan deviation, invalidate reuse for that exact identity and force the
   normal approval request path.
3. Preserve the deviation audit event and exact argument binding.
4. Rerun plan, adversarial, and CLI runtime tests.

### Acceptance

- The second out-of-plan call cannot execute solely from the old standing
  grant.
- A fresh explicit approval may authorize the exact deviation; denial stops
  without mutation.
- In-plan writes and non-plan standing grants retain existing behavior.

### Risks

- Invalidating all grants would be broader than necessary; only the deviating
  identity is affected.

## 4. Make release dry-run platform labels honest

### Goal

`release_dry_run.py --build` must label the artifact with the platform actually
built, never label a macOS host binary as linux-x64.

### Evidence

- `scripts/release_dry_run.py` iterates both platforms and, for
  `platform == "linux-x64" and args.build`, runs a host `cargo build` without
  `--target`, then records the host binary under linux-x64.
- `docs/release-preparation.md` describes a linux-x64 artifact built on the
  local host, while the recorded verification host is macOS arm64.
- `scripts/test_release_dry_run.py` exercises only the no-build path, so it
  cannot detect this mislabeling.

### Steps

1. Add a build-mode regression using an isolated fake Cargo/repository and
   assert that only the detected host platform is marked built.
2. Detect the supported host platform and build/hash `target/release/loom-code`
   for that platform only.
3. Leave the other platform explicitly unbuilt/pending with no invented hash;
   fail clearly on an unsupported build host.
4. Update release-preparation wording to describe host-platform behavior.
5. Run the Python tests and CI-equivalent no-build dry-run.

### Acceptance

- On macOS arm64, `--build` marks darwin-arm64 built and linux-x64 not built.
- On Linux x64, `--build` marks linux-x64 built and darwin-arm64 pending CI.
- No manifest contains a hash for an artifact that was not built.
- No tag, upload, or publication occurs.

### Risks

- Cross-compilation is not implemented by this script; do not imply it.
- Existing historical manifests/evidence are not rewritten.

## 5. Accept plan journal events in the strict schema

### Goal

Allow the runtime's `plan_proposed`, `plan_approved`, and `plan_deviation`
events to be journaled and verified instead of failing with an invalid-field
error.

### Evidence

- The new plan-deviation runtime regression initially returned
  `stop_reason: error`, `detail: agent run failed`, exit 2 before any write.
- `crates/core/src/loop_state.rs` records top-level `plan_id` on plan events
  and top-level `path` on `plan_deviation`.
- `crates/core/src/journal.rs::validate_event` has no valid match arm for
  `plan_id` or `path`, so it rejects those fields as unknown.
- Existing plan tests exercise only the pure `Plan` API and never append these
  events to a real journal.

### Steps

1. Add a journal regression that appends and verifies all three plan event
   kinds with their runtime fields.
2. Validate non-empty string `plan_id` and `path` fields in the strict schema.
3. Rerun the plan runtime regression and conformance tests.

### Acceptance

- Plan proposal/approval/deviation events append, hash-chain, and verify.
- Unknown journal fields and invalid existing schemas remain rejected.
- The plan-deviation runtime test reaches approval handling instead of
  `agent run failed`.

### Risks

- Do not weaken validation for unrelated fields; only add the two fields
  already emitted by the runtime.

## Verification and boundaries

Run, in order:

```sh
export PATH="$HOME/.rustup/toolchains/stable-aarch64-apple-darwin/bin:$PATH"
cargo fmt --all -- --check
cargo build --workspace --all-targets --locked
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --locked -p loom-code-core --test conformance -- --nocapture
python3 -m unittest scripts/test_release_dry_run.py
python3 scripts/release_dry_run.py --output target/release-dry-run
```

Also run available CLI/headless examples (`--version`, `--help`,
`--list-skills`, `--audit`, and loopback-provider tests), a non-terminal TUI
probe, and a localhost Studio probe. Record actual exit codes and environment
limits. Physical-terminal TUI interaction, Windows/Linux runtime, signing,
notarization, and publication remain out of scope unless separately verified.

## Execution record

### Baseline and observed failures

- Bare `cargo` was absent from the worker `PATH` (exit 127). Adding only
  `~/.cargo/bin` exposed Cargo/rustc/rustdoc but not Clippy/rustfmt
  (exit 101). Using the installed toolchain `bin` directory resolved this.
- The release-script build regression failed before the fix: a simulated
  Darwin/arm64 host produced `linux-x64` as the built platform and left
  darwin-arm64 `pending_ci`.
- The first plan-deviation runtime regression returned exit 2,
  `stop_reason: error`, `detail: agent run failed`. Root cause: the strict
  journal schema rejected the runtime's top-level `plan_id`/`path` fields.
- One full workspace test run intermittently failed in
  `loop_state::rollback::tests::rejects_missing_intermediate_blob_and_user_edits_before_any_undo`
  with `cannot acquire journal write lock`. Three isolated single-threaded
  reruns and the subsequent full workspace run passed; the failure was not
  reproduced and no unrelated rollback code was changed.
- The first version of the new MCP test helper had a Rust borrow-after-move
  compile error; it was fixed before the regression suite passed.

### Implemented changes

- `crates/core/src/loop_state.rs`: plan-mode non-read MCP denial, autonomous
  non-read MCP denial, MCP pending/resolved/reuse audit, exact standing grants,
  plan-deviation grant invalidation, live modified-file tracking, and pending
  approval removal by approval id.
- `crates/core/src/journal.rs`: accept non-empty `plan_id` and `path` fields;
  add plan-event journal roundtrip test.
- `scripts/release_dry_run.py`: detect the supported host platform and label
  only the actually built host artifact; reject unsupported `--build` hosts.
- `scripts/test_release_dry_run.py`: host-platform build labeling and
  unsupported-host regressions.
- `crates/cli/tests/m4_runtime.rs`: six MCP runtime governance/audit tests.
- `crates/cli/tests/m3_governance.rs`: checkpoint live-state and plan-deviation
  standing-grant tests.
- `docs/release-preparation.md`, `README.md`, `README.zh-CN.md`: align platform
  wording and local test count.

### Final verification

All commands used
`PATH="$HOME/.rustup/toolchains/stable-aarch64-apple-darwin/bin:$PATH"`.

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | pass |
| `cargo build --workspace --all-targets --locked` | pass |
| `cargo test --workspace --locked` | pass, 207 cases |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | pass |
| `cargo test --locked -p loom-code-core --test conformance -- --nocapture` | pass, 7/7 |
| `python3 -m unittest scripts/test_release_dry_run.py -v` | pass, 3 tests |
| `python3 scripts/release_dry_run.py --output target/release-dry-run` | pass, no publish |
| `python3 scripts/release_dry_run.py --build --output target/release-dry-run-build` | pass, darwin-arm64 built, linux-x64 not built |
| `target/debug/loom-code --version` | pass, `loom-code 0.1.1` |
| `target/debug/loom-code --help` | pass |
| `target/debug/loom-code --list-skills` | pass, `[]` |
| `target/debug/loom-code --audit bench/results/journals/task-E1-read-readme.jsonl` | pass, `verified: true`, 17 events |
| `target/release/loom-code --version` | pass, `loom-code 0.1.1` |
| Non-terminal TUI probe | exit 2, `Device not configured (os error 6)` |
| Studio localhost probe | unauthorized 401, authorized JSON 200, POST 405 |

The release `--build` run emitted a toolchain warning: `rust-objcopy` could not
load `libLLVM.dylib`, so debug-info stripping failed. The release binary still
built and ran; this is an environment/toolchain packaging limitation, not a
product test failure.

### Remaining unverified items

- Physical-terminal TUI interaction.
- Windows/Linux installation and runtime on corresponding hosts.
- Browser-download Gatekeeper/quarantine behavior, signing, and notarization.
- The intermittent rollback journal-lock failure was not reproduced; it is
  recorded rather than patched without evidence.
- No sibling repository was modified. No commit, push, PR, merge, tag, or
  publication was performed.
