#!/usr/bin/env python3
"""Prepare release artifacts without tagging, publishing, or uploading.

``--build`` builds and hashes the supported host platform only. The other
platform remains explicitly unbuilt or pending CI; a null hash is not evidence.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import platform
import subprocess
from pathlib import Path

TARGETS = {"darwin-arm64": "aarch64-apple-darwin",
           "linux-x64": "x86_64-unknown-linux-gnu"}


def host_platform() -> str | None:
    system = platform.system()
    machine = platform.machine().lower()
    if system == "Darwin" and machine in {"arm64", "aarch64"}:
        return "darwin-arm64"
    if system == "Linux" and machine in {"x86_64", "amd64"}:
        return "linux-x64"
    return None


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
    host = host_platform() if args.build else None
    if args.build and host is None:
        parser.error("--build supports darwin-arm64 and linux-x64 hosts only")
    output.mkdir(parents=True, exist_ok=True)
    artifacts = []
    for platform_name, target in TARGETS.items():
        command = ["cargo", "build", "--release", "--locked"]
        if not (args.build and platform_name == host):
            command.extend(["--target", target])
        entry: dict = {"platform": platform_name, "target": target,
                       "build_command": " ".join(command)}
        binary = repo / "target" / target / "release" / "loom-code"
        if args.build and platform_name == host:
            subprocess.run(command, cwd=repo, check=True)
            binary = repo / "target" / "release" / "loom-code"
        if binary.is_file() and (not args.build or platform_name == host):
            entry["status"] = "built"
            entry["binary"] = str(binary.relative_to(repo))
            entry["sha256"] = sha256(binary)
            entry["bytes"] = binary.stat().st_size
        elif platform_name == "darwin-arm64":
            entry["status"] = "pending_ci"
            entry["note"] = ("produced by .github/workflows/release.yml "
                             "(workflow_dispatch); not built by this host run")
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
