#!/usr/bin/env python3
"""Prepare release artifacts without tagging, publishing, or uploading.

The linux-x64 artifact is built and hashed on the local host with
``--build``. The darwin-arm64 artifact is produced by the
``workflow_dispatch``-only GitHub workflow in
``.github/workflows/release.yml``; until that workflow runs, the manifest
marks it ``pending_ci`` and records no hash. A null hash is not evidence.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import subprocess
from pathlib import Path

TARGETS = {"darwin-arm64": "aarch64-apple-darwin",
           "linux-x64": "x86_64-unknown-linux-gnu"}


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo", type=Path,
                        default=Path(__file__).resolve().parents[1])
    parser.add_argument("--output", type=Path,
                        default=Path("bench/results"))
    parser.add_argument("--build", action="store_true",
                        help="build the host target before hashing")
    args = parser.parse_args()
    repo = args.repo.resolve()
    output = (repo / args.output).resolve() \
        if not args.output.is_absolute() else args.output
    output.mkdir(parents=True, exist_ok=True)
    artifacts = []
    for platform, target in TARGETS.items():
        command = ["cargo", "build", "--release", "--locked",
                   "--target", target]
        entry: dict = {"platform": platform, "target": target,
                       "build_command": " ".join(command)}
        binary = repo / "target" / target / "release" / "loom-code"
        host_binary = repo / "target" / "release" / "loom-code"
        if platform == "linux-x64" and args.build:
            subprocess.run(["cargo", "build", "--release", "--locked"],
                           cwd=repo, check=True)
            binary = host_binary
        if binary.is_file():
            entry["status"] = "built"
            entry["binary"] = str(binary.relative_to(repo))
            entry["sha256"] = sha256(binary)
            entry["bytes"] = binary.stat().st_size
        elif platform == "darwin-arm64":
            entry["status"] = "pending_ci"
            entry["note"] = ("produced by .github/workflows/release.yml "
                             "(workflow_dispatch); not built on this host")
        else:
            entry["status"] = "not_built"
            entry["note"] = "run with --build on a linux-x64 host"
        artifacts.append(entry)
    head = subprocess.run(["git", "-C", str(repo), "rev-parse", "HEAD"],
                          text=True, capture_output=True)
    manifest = {"format": 2, "mode": "build" if args.build else "dry-run",
                "tag_created": False, "published": False,
                "head": head.stdout.strip() if head.returncode == 0 else None,
                "artifacts": artifacts}
    path = output / "release-manifest.json"
    path.write_text(json.dumps(manifest, indent=2, sort_keys=True) + "\n",
                    encoding="utf-8")
    print(path)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
