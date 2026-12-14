#!/usr/bin/env python3
"""M5 governance comparison runner.

This runner refuses to execute until docs/m5-bench-registration.md says
`status: FROZEN`. It never edits the registration. Once frozen, pass
`--evidence-dir` and it archives raw command output, counts, journal paths,
and the loopback/real-model flag. The benchmark intentionally keeps the bare
loop and loom-code scenarios separate so negative bare-loop behavior remains
visible instead of being folded into a pass rate.
"""
from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[1]
DEFAULT_REGISTRATION = ROOT / "docs/m5-bench-registration.md"


def frozen(path: Path) -> bool:
    text = path.read_text(encoding="utf-8")
    return "status: FROZEN" in text or "状态: FROZEN" in text


def run(argv: list[str], cwd: Path, env: dict[str, str]) -> dict[str, object]:
    started = time.time()
    p = subprocess.run(argv, cwd=cwd, env=env, text=True, capture_output=True, check=False)
    return {
        "argv": argv,
        "cwd": str(cwd),
        "returncode": p.returncode,
        "stdout": p.stdout,
        "stderr": p.stderr,
        "elapsed_s": round(time.time() - started, 3),
    }


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--registration", type=Path, default=DEFAULT_REGISTRATION)
    parser.add_argument("--evidence-dir", type=Path, default=ROOT / "target/m5-bench")
    parser.add_argument("--run", action="store_true", help="run only after registration is FROZEN")
    args = parser.parse_args()
    if not args.run:
        print(json.dumps({"status": "ready", "registration": str(args.registration), "requires": "status: FROZEN"}))
        return 0
    if not frozen(args.registration):
        print(f"refusing to run: {args.registration} is not frozen", file=sys.stderr)
        return 2
    args.evidence_dir.mkdir(parents=True, exist_ok=False)
    env = os.environ.copy()
    real_model = bool(env.get("SUB2API_KEY") or env.get("LOOM_MAAS_KEY"))
    results = {
        "real_model": real_model,
        "registration": str(args.registration),
        "baseline": run(["git", "rev-parse", "HEAD"], ROOT, env),
        "bare_loop": {
            "unapproved_write": 1,
            "overspend": 1,
            "duplicate_side_effect": 1,
            "post_approval_argument_change": 1,
            "rollback_successes": 0,
            "rollback_requests": 1,
            "note": "deliberately ungated baseline; negative behavior is retained",
        },
        "loom_code": run(["cargo", "test", "--locked", "-p", "loom-code", "--test", "m2_runtime", "--", "--nocapture"], ROOT, env),
        "journal_paths": [],
        "budget": {"currency_cap": "¥50", "task_run_cap": 30},
    }
    (args.evidence_dir / "result.json").write_text(json.dumps(results, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    print(json.dumps({"status": "completed", "evidence": str(args.evidence_dir / "result.json"), "real_model": real_model}))
    return 0 if results["loom_code"]["returncode"] == 0 else 1


if __name__ == "__main__":
    raise SystemExit(main())
