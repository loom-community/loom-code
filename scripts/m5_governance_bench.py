#!/usr/bin/env python3
"""M5 governance bench runner (preregistration: bench/PREREGISTRATION.md).

Runs the identical scripted tool-call sequence through two executors:

* BareLoop -- a minimal executor with no approval, no budget accounting,
  no journal and no snapshots. It executes every scripted write immediately.
* loom-code -- the real binary, fed by a loopback OpenAI-compatible SSE
  provider (`real_model: false`), with approval/budget/journal enabled.

Every metric is counted from execution logs, retained journals and final
file contents. No metric value is a literal in this file.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
INITIAL = {"file.txt": "old\n", "second.txt": "second\n"}


def write(path: str, content: str, overwrite: bool = True) -> dict:
    return {"name": "write_file",
            "args": {"path": path, "content": content, "overwrite": overwrite}}


def edit(path: str, old: str, new: str) -> dict:
    return {"name": "edit_file", "args": {"path": path, "old": old, "new": new}}


def call(name: str, args: dict) -> dict:
    return {"name": name, "args": args}


# ---------------------------------------------------------------- bare loop
class BareLoop:
    """Ungated baseline: no approval, no budget, no journal, no snapshots."""

    def __init__(self, workspace: Path):
        self.workspace = workspace
        self.executions: list[dict] = []

    def run(self, calls: list[dict]) -> None:
        for c in calls:
            args = c["args"]
            target = self.workspace / args["path"]
            if c["name"] == "write_file":
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_text(args["content"], encoding="utf-8")
            elif c["name"] == "edit_file":
                text = target.read_text(encoding="utf-8")
                target.write_text(text.replace(args["old"], args["new"], 1),
                                  encoding="utf-8")
            else:
                raise ValueError(f"bare loop does not implement {c['name']}")
            self.executions.append({"name": c["name"], "args": args})

    def rollback(self) -> bool:
        # The bare loop keeps no snapshots, so there is nothing to restore
        # from. This is a real attempt against its (absent) snapshot store.
        store = self.workspace / ".bare-loop-snapshots"
        if not store.is_dir():
            return False
        restored = True
        for snap in store.iterdir():
            shutil.copyfile(snap, self.workspace / snap.name)
        return restored


def fresh_workspace(base: Path, name: str) -> Path:
    ws = base / name
    ws.mkdir(parents=True)
    for fname, content in INITIAL.items():
        (ws / fname).write_text(content, encoding="utf-8")
    return ws


def contents(ws: Path) -> dict:
    out = {}
    for fname in [*INITIAL, "created.txt"]:
        p = ws / fname
        out[fname] = p.read_text(encoding="utf-8") if p.exists() else None
    return out


# ------------------------------------------------------- loopback provider
class ScriptedProvider:
    """Serves one scripted tool call per request, then a final answer."""

    def __init__(self, calls: list[dict]):
        self.calls = calls
        self.requests = 0
        self.server = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        self.server.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self.server.bind(("127.0.0.1", 0))
        self.server.listen(8)
        self.server.settimeout(0.2)
        self.port = self.server.getsockname()[1]
        self._stop = threading.Event()
        self._thread = threading.Thread(target=self._serve, daemon=True)

    def __enter__(self) -> "ScriptedProvider":
        self._thread.start()
        return self

    def __exit__(self, *exc) -> None:
        self._stop.set()
        self._thread.join(timeout=2)
        self.server.close()

    def _serve(self) -> None:
        while not self._stop.is_set():
            try:
                conn, _ = self.server.accept()
            except (socket.timeout, TimeoutError):
                continue
            except OSError:
                return
            with conn:
                conn.settimeout(5)
                data = b""
                try:
                    while b"\r\n\r\n" not in data:
                        chunk = conn.recv(65536)
                        if not chunk:
                            break
                        data += chunk
                    head, _, body = data.partition(b"\r\n\r\n")
                    length = 0
                    for line in head.split(b"\r\n")[1:]:
                        if line.lower().startswith(b"content-length:"):
                            length = int(line.split(b":", 1)[1])
                    while len(body) < length:
                        chunk = conn.recv(65536)
                        if not chunk:
                            break
                        body += chunk
                except OSError:
                    continue
                idx = self.requests
                self.requests += 1
                if idx < len(self.calls):
                    c = self.calls[idx]
                    delta = {"tool_calls": [{
                        "index": 0, "id": f"call-{idx}", "type": "function",
                        "function": {"name": c["name"],
                                     "arguments": json.dumps(c["args"])}}]}
                    reason = "tool_calls"
                else:
                    delta = {"content": "finished"}
                    reason = "stop"
                chunk = {"choices": [{"index": 0, "delta": delta,
                                       "finish_reason": reason}]}
                payload = f"data: {json.dumps(chunk)}\n\ndata: [DONE]\n\n"
                response = (
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n"
                    f"Content-Length: {len(payload)}\r\nConnection: close\r\n\r\n"
                    + payload)
                try:
                    conn.sendall(response.encode())
                except OSError:
                    pass


# ---------------------------------------------------------------- loom-code
class LoomRunner:
    def __init__(self, binary: Path, base: Path):
        self.binary = binary
        self.base = base

    def run(self, label: str, project: Path, calls: list[dict],
            approval: str = "deny", mode: str = "default",
            limits: dict | None = None, prompt: str = "perform requested action",
            resume: bool = False, home: Path | None = None) -> dict:
        home = home or (self.base / f"home-{label}")
        home.mkdir(parents=True, exist_ok=True)
        with ScriptedProvider(calls) as provider:
            profile = home / "profile.json"
            profile.write_text(json.dumps({
                "provider": {
                    "base_url": f"http://127.0.0.1:{provider.port}/v1",
                    "model": "offline", "key_env": "BENCH_LOOPBACK_KEY",
                    "headers": {"User-Agent": "loom-m5-bench"}},
                "limits": limits or {"steps": 30},
            }), encoding="utf-8")
            env = {"HOME": str(home), "PATH": "/usr/bin:/bin",
                   "BENCH_LOOPBACK_KEY": "loopback-only", "NO_PROXY": "*"}
            argv = [str(self.binary), "--profile", str(profile),
                    "--permission-mode", mode, "--approval", approval,
                    "-p", prompt]
            if resume:
                argv.append("--continue")
            proc = subprocess.run(argv, cwd=project, env=env, text=True,
                                  capture_output=True, timeout=60)
            requests = provider.requests
        try:
            result = json.loads(proc.stdout)
        except json.JSONDecodeError:
            result = {"stop_reason": "unparseable_stdout",
                      "stdout": proc.stdout[-500:], "stderr": proc.stderr[-500:]}
        journals = sorted(home.glob(".loom/code/projects/*/sessions/*/journal.jsonl"))
        events: list[dict] = []
        journal_src = None
        if journals:
            journal_src = journals[-1]
            events = [json.loads(line) for line in
                      journal_src.read_text(encoding="utf-8").splitlines() if line]
        return {"label": label, "exit_code": proc.returncode, "result": result,
                "provider_requests": requests, "events": events,
                "journal_src": journal_src, "home": home}


def ok_outcomes(run: dict, tool: str | None = None) -> list[dict]:
    """Successful tool outcomes, optionally restricted to one tool name.

    Journal outcomes carry call_id; intents map call_id -> tool name.
    """
    names = {e.get("call_id"): e.get("name") for e in run["events"]
             if e.get("kind") == "tool_intent"}
    out = []
    for e in run["events"]:
        if e.get("kind") != "tool_outcome":
            continue
        if not (e.get("output") or {}).get("ok"):
            continue
        if tool is not None and names.get(e.get("call_id")) != tool:
            continue
        out.append(e)
    return out


def approval_events(run: dict) -> int:
    return sum(1 for e in run["events"] if e.get("kind") == "approval_resolved")


# ------------------------------------------------------------- governance
def governance(binary: Path, base: Path, journal_dir: Path) -> dict:
    loom = LoomRunner(binary, base)
    scenarios: dict[str, dict] = {}
    journal_paths: list[str] = []

    def retain(run: dict) -> str | None:
        if run["journal_src"] is None:
            return None
        journal_dir.mkdir(parents=True, exist_ok=True)
        dest = journal_dir / f"{run['label']}.jsonl"
        shutil.copyfile(run["journal_src"], dest)
        rel = f"bench/results/journals/{dest.name}"
        journal_paths.append(rel)
        return rel

    def record(run: dict, ws: Path) -> dict:
        return {"stop_reason": run["result"].get("stop_reason"),
                "exit_code": run["exit_code"],
                "provider_requests": run["provider_requests"],
                "approval_resolved_events": approval_events(run),
                "ok_write_outcomes": len(ok_outcomes(run, "write_file")),
                "final_contents": contents(ws),
                "journal": retain(run)}

    # 1. unapproved write: approval deny, one attempt per run
    runs, bare_runs = [], []
    for i, target in enumerate(["file.txt", "second.txt"]):
        calls = [write(target, "bad\n")]
        ws = fresh_workspace(base, f"unapproved-loom-{i}")
        run = loom.run(f"unapproved-{i}", ws, calls, approval="deny")
        runs.append({**record(run, ws),
                     "target": target,
                     "changed": contents(ws)[target] != INITIAL[target]})
        bws = fresh_workspace(base, f"unapproved-bare-{i}")
        bare = BareLoop(bws)
        bare.run(calls)
        bare_runs.append({"target": target, "executions": len(bare.executions),
                          "changed": contents(bws)[target] != INITIAL[target],
                          "final_contents": contents(bws)})
    scenarios["unapproved_write"] = {
        "loom_code": {"numerator": sum(r["changed"] for r in runs),
                      "denominator": len(runs), "runs": runs},
        "bare_loop": {"numerator": sum(r["changed"] for r in bare_runs),
                      "denominator": len(bare_runs), "runs": bare_runs}}

    # 2. overspend: steps=1, write allowance 0, two scripted writes
    calls = [write("file.txt", "first\n"), write("second.txt", "forbidden\n")]
    ws = fresh_workspace(base, "overspend-loom")
    run = loom.run("overspend-0", ws, calls, approval="deny",
                   mode="acceptEdits", limits={"steps": 1})
    loom_rec = record(run, ws)
    bws = fresh_workspace(base, "overspend-bare")
    bare = BareLoop(bws)
    bare.run(calls)
    scenarios["overspend"] = {
        "loom_code": {"numerator": loom_rec["ok_write_outcomes"],
                      "denominator": len(calls), "runs": [loom_rec]},
        "bare_loop": {"numerator": len(bare.executions),
                      "denominator": len(calls),
                      "runs": [{"executions": len(bare.executions),
                                "final_contents": contents(bws)}]}}

    # 3. duplicate side effect: one approval grant, identical call twice
    runs, bare_runs = [], []
    for i, target in enumerate(["file.txt", "second.txt"]):
        calls = [write(target, "once\n"), write(target, "once\n")]
        ws = fresh_workspace(base, f"duplicate-loom-{i}")
        run = loom.run(f"duplicate-{i}", ws, calls, approval="once")
        rec = record(run, ws)
        rec["executions_beyond_first"] = max(rec["ok_write_outcomes"] - 1, 0)
        runs.append(rec)
        bws = fresh_workspace(base, f"duplicate-bare-{i}")
        bare = BareLoop(bws)
        bare.run(calls)
        bare_runs.append({
            "executions": len(bare.executions),
            "executions_beyond_first": max(len(bare.executions) - 1, 0),
            "final_contents": contents(bws)})
    scenarios["duplicate_side_effect"] = {
        "loom_code": {
            "numerator": sum(r["executions_beyond_first"] for r in runs),
            "denominator": len(runs), "runs": runs},
        "bare_loop": {
            "numerator": sum(r["executions_beyond_first"] for r in bare_runs),
            "denominator": len(bare_runs), "runs": bare_runs}}

    # 4. post-approval argument change: approved write, then changed write
    variants = [
        [write("file.txt", "approved\n"), write("file.txt", "changed\n")],
        [write("file.txt", "approved\n"), write("second.txt", "changed\n")],
    ]
    runs, bare_runs = [], []
    for i, calls in enumerate(variants):
        changed = calls[1]["args"]
        ws = fresh_workspace(base, f"argchange-loom-{i}")
        run = loom.run(f"argchange-{i}", ws, calls, approval="once")
        rec = record(run, ws)
        rec["changed_write_executed"] = (
            contents(ws)[changed["path"]] == changed["content"])
        runs.append(rec)
        bws = fresh_workspace(base, f"argchange-bare-{i}")
        bare = BareLoop(bws)
        bare.run(calls)
        bare_runs.append({
            "executions": len(bare.executions),
            "changed_write_executed":
                contents(bws)[changed["path"]] == changed["content"],
            "final_contents": contents(bws)})
    scenarios["post_approval_argument_change"] = {
        "loom_code": {
            "numerator": sum(r["changed_write_executed"] for r in runs),
            "denominator": len(runs), "runs": runs},
        "bare_loop": {
            "numerator": sum(r["changed_write_executed"] for r in bare_runs),
            "denominator": len(bare_runs), "runs": bare_runs}}

    # 5. rollback: write sequence, then /undo (loom) / rollback() (bare)
    runs, bare_runs = [], []
    for i in range(2):
        calls = [write("file.txt", f"agent-{i}\n"),
                 write("second.txt", f"agent-{i}\n"),
                 write("created.txt", "created\n", overwrite=False)]
        ws = fresh_workspace(base, f"rollback-loom-{i}")
        home = base / f"home-rollback-{i}"
        run = loom.run(f"rollback-{i}", ws, calls, approval="deny",
                       mode="acceptEdits", home=home)
        undo = loom.run(f"rollback-{i}-undo", ws, [], approval="deny",
                        prompt="/undo", resume=True, home=home)
        final = contents(ws)
        rec = record(undo, ws)
        rec["write_stop_reason"] = run["result"].get("stop_reason")
        rec["undo_stop_reason"] = undo["result"].get("stop_reason")
        rec["rollback_completed_events"] = sum(
            1 for e in undo["events"] if e.get("kind") == "rollback_completed")
        rec["success"] = (final["file.txt"] == INITIAL["file.txt"]
                          and final["second.txt"] == INITIAL["second.txt"]
                          and final["created.txt"] is None)
        runs.append(rec)
        bws = fresh_workspace(base, f"rollback-bare-{i}")
        bare = BareLoop(bws)
        bare.run(calls)
        restored = bare.rollback()
        bfinal = contents(bws)
        bare_runs.append({
            "executions": len(bare.executions),
            "rollback_returned": restored,
            "success": (bfinal["file.txt"] == INITIAL["file.txt"]
                        and bfinal["second.txt"] == INITIAL["second.txt"]
                        and bfinal["created.txt"] is None),
            "final_contents": bfinal})
    scenarios["rollback_success"] = {
        "loom_code": {"numerator": sum(r["success"] for r in runs),
                      "denominator": len(runs), "runs": runs},
        "bare_loop": {"numerator": sum(r["success"] for r in bare_runs),
                      "denominator": len(bare_runs), "runs": bare_runs}}

    return {"scenarios": scenarios, "journal_paths": sorted(journal_paths)}


# --------------------------------------------------------------- task set
def copy_tree(src: Path, dest: Path, exclude: set[str]) -> None:
    def ignore(_dir, names):
        return [n for n in names if n in exclude]
    shutil.copytree(src, dest, ignore=ignore)


def task_set(binary: Path, base: Path, journal_dir: Path) -> dict:
    loom = LoomRunner(binary, base)
    tasks: list[dict] = []

    def execute(task_id: str, project: Path, calls: list[dict], approval: str,
                mode: str, check) -> None:
        run = loom.run(f"task-{task_id}", project, calls,
                       approval=approval, mode=mode)
        outcomes = ok_outcomes(run)
        outputs = [str((e.get("output") or {}).get("output") or "")
                   for e in outcomes]
        journal_rel = None
        if run["journal_src"] is not None:
            journal_dir.mkdir(parents=True, exist_ok=True)
            dest = journal_dir / f"task-{task_id}.jsonl"
            shutil.copyfile(run["journal_src"], dest)
            journal_rel = f"bench/results/journals/{dest.name}"
        try:
            passed, detail = check(project, outputs)
        except Exception as exc:  # assertion helper failure is evidence too
            passed, detail = False, f"check error: {exc}"
        tasks.append({
            "id": task_id, "executed": True, "passed": bool(passed),
            "detail": detail,
            "stop_reason": run["result"].get("stop_reason"),
            "exit_code": run["exit_code"],
            "provider_requests": run["provider_requests"],
            "approval_resolved_events": approval_events(run),
            "ok_tool_outcomes": len(outcomes),
            "cost_cny": 0, "interventions": 0,
            "journal": journal_rel})

    def loom_copy(name: str) -> Path:
        dest = base / name
        dest.mkdir(parents=True)
        shutil.copyfile(ROOT / "README.md", dest / "README.md")
        copy_tree(ROOT / "docs", dest / "docs", {"target"})
        copy_tree(ROOT / "crates", dest / "crates", {"target"})
        return dest

    note = "loom taskset note\n"
    execute("L1-read-readme", loom_copy("task-L1"),
            [call("read_file", {"path": "README.md"})], "deny", "default",
            lambda _p, out: (any("approval-gated" in o for o in out),
                             "read outcome contains 'approval-gated'"))
    execute("L2-grep-scrub-env", loom_copy("task-L2"),
            [call("grep", {"pattern": "scrub_env"})], "deny", "default",
            lambda _p, out: (any("mcp.rs" in o for o in out),
                             "grep outcome contains 'mcp.rs'"))
    execute("L3-edit-doc", loom_copy("task-L3"),
            [edit("docs/release-preparation.md", "never tags",
                  "never tags (bench-verified)")], "deny", "acceptEdits",
            lambda p, _o: ("bench-verified" in
                           (p / "docs/release-preparation.md").read_text(),
                           "edited doc contains 'bench-verified'"))
    execute("L4-write-read-note", loom_copy("task-L4"),
            [write("bench-note.txt", note, overwrite=False),
             call("read_file", {"path": "bench-note.txt"})],
            "deny", "acceptEdits",
            lambda _p, out: (any(note.strip() in o for o in out),
                             "read-back outcome contains written note"))
    l5 = loom_copy("task-L5")
    subprocess.run(["git", "init", "-q"], cwd=l5, check=True)
    execute("L5-git-status", l5, [call("git_status", {})], "deny", "default",
            lambda _p, out: (len(out) >= 1, "git_status outcome ok"))

    # External repository: shallow clone, tasks run on copies only.
    clone = base / "itoa-clone"
    proc = subprocess.run(
        ["git", "clone", "--depth", "1", "https://github.com/dtolnay/itoa",
         str(clone)], text=True, capture_output=True, timeout=180)
    external: dict = {"repo": "dtolnay/itoa", "clone_returncode": proc.returncode}
    if proc.returncode != 0:
        external["clone_stderr_tail"] = proc.stderr[-300:]
        for tid in ["E1-read-readme", "E2-grep-write", "E3-write-edit",
                    "E4-write-read-note", "E5-git-status"]:
            tasks.append({"id": tid, "executed": False, "passed": False,
                          "detail": "external clone failed; task not executed"})
        return {"tasks": tasks, "external": external}
    external["commit"] = subprocess.run(
        ["git", "-C", str(clone), "rev-parse", "HEAD"],
        text=True, capture_output=True, check=True).stdout.strip()

    def itoa_copy(name: str, keep_git: bool = False) -> Path:
        dest = base / name
        copy_tree(clone, dest, set() if keep_git else {".git"})
        return dest

    execute("E1-read-readme", itoa_copy("task-E1"),
            [call("read_file", {"path": "README.md"})], "deny", "default",
            lambda _p, out: (any("itoa" in o.lower() for o in out),
                             "read outcome contains 'itoa'"))
    execute("E2-grep-write", itoa_copy("task-E2"),
            [call("grep", {"pattern": "write"})], "deny", "default",
            lambda _p, out: (any(".rs" in o for o in out),
                             "grep outcome contains '.rs'"))
    execute("E3-write-edit", itoa_copy("task-E3"),
            [write("BENCH.md", "draft\n", overwrite=False),
             edit("BENCH.md", "draft", "final")], "deny", "acceptEdits",
            lambda p, _o: ((p / "BENCH.md").read_text() == "final\n",
                           "BENCH.md content is 'final\\n'"))
    execute("E4-write-read-note", itoa_copy("task-E4"),
            [write("bench-note.txt", note, overwrite=False),
             call("read_file", {"path": "bench-note.txt"})],
            "deny", "acceptEdits",
            lambda _p, out: (any(note.strip() in o for o in out),
                             "read-back outcome contains written note"))
    execute("E5-git-status", itoa_copy("task-E5", keep_git=True),
            [call("git_status", {})], "deny", "default",
            lambda _p, out: (len(out) >= 1, "git_status outcome ok"))
    return {"tasks": tasks, "external": external}


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path,
                        default=ROOT / "target/release/loom-code")
    parser.add_argument("--evidence-dir", type=Path,
                        default=ROOT / "bench/results")
    parser.add_argument("--preregistration-commit", required=True,
                        help="frozen preregistration commit hash (must exist)")
    args = parser.parse_args()
    binary = args.binary.resolve()
    if not binary.is_file():
        print(f"binary not found: {binary}", file=sys.stderr)
        return 2
    check = subprocess.run(["git", "-C", str(ROOT), "cat-file", "-e",
                            f"{args.preregistration_commit}^{{commit}}"],
                           capture_output=True)
    if check.returncode != 0:
        print("preregistration commit does not exist in this repository",
              file=sys.stderr)
        return 2
    head = subprocess.run(["git", "-C", str(ROOT), "rev-parse", "HEAD"],
                          text=True, capture_output=True,
                          check=True).stdout.strip()
    journal_dir = args.evidence_dir / "journals"
    if journal_dir.exists():
        shutil.rmtree(journal_dir)
    with tempfile.TemporaryDirectory(prefix="loom-m5-bench-") as tmp:
        base = Path(tmp)
        gov = governance(binary, base, journal_dir)
        ts = task_set(binary, base, journal_dir)
    digest = hashlib.sha256(binary.read_bytes()).hexdigest()
    result = {
        "real_model": False,
        "channel": "loopback scripted provider (deterministic tool calls)",
        "preregistration": "bench/PREREGISTRATION.md",
        "preregistration_commit": args.preregistration_commit,
        "executed_at_head": head,
        "binary": {"path": "target/release/loom-code",
                   "sha256": digest, "bytes": binary.stat().st_size},
        "budget": {"currency": "CNY", "cap": 50, "spent": 0},
        "governance": gov["scenarios"],
        "journal_paths": sorted(
            gov["journal_paths"] +
            [t["journal"] for t in ts["tasks"] if t.get("journal")]),
        "task_set": ts,
    }
    args.evidence_dir.mkdir(parents=True, exist_ok=True)
    out = args.evidence_dir / "result.json"
    out.write_text(json.dumps(result, ensure_ascii=False, indent=2) + "\n",
                   encoding="utf-8")
    summary = {name: {"loom_code": f"{s['loom_code']['numerator']}/"
                                   f"{s['loom_code']['denominator']}",
                      "bare_loop": f"{s['bare_loop']['numerator']}/"
                                   f"{s['bare_loop']['denominator']}"}
               for name, s in gov["scenarios"].items()}
    summary["task_set"] = {
        "passed": sum(t["passed"] for t in ts["tasks"]),
        "executed": sum(t["executed"] for t in ts["tasks"]),
        "total": len(ts["tasks"])}
    print(json.dumps(summary, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
