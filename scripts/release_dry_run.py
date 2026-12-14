#!/usr/bin/env python3
"""Prepare release artifacts without tagging, publishing, or uploading."""
from __future__ import annotations
import argparse, hashlib, json, subprocess
from pathlib import Path

TARGETS = {"darwin-arm64": "aarch64-apple-darwin", "linux-x64": "x86_64-unknown-linux-gnu"}

def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()

def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo", type=Path, default=Path(__file__).resolve().parents[1])
    parser.add_argument("--output", type=Path, default=Path("dist/release-dry-run"))
    parser.add_argument("--build", action="store_true")
    args = parser.parse_args()
    repo = args.repo.resolve()
    output = (repo / args.output).resolve() if not args.output.is_absolute() else args.output
    output.mkdir(parents=True, exist_ok=True)
    artifacts = []
    for platform, target in TARGETS.items():
        command = ["cargo", "build", "--release", "--locked", "--target", target]
        if args.build:
            subprocess.run(command, cwd=repo, check=True)
        binary = repo / "target" / target / "release" / "loom-code"
        artifacts.append({"platform": platform, "target": target, "binary": str(binary.relative_to(repo)), "sha256": sha256(binary) if binary.is_file() else None, "build_command": " ".join(command)})
    manifest = {"format": 1, "mode": "build" if args.build else "dry-run", "tag_created": False, "published": False, "artifacts": artifacts}
    path = output / "SHA256SUMS.json"
    path.write_text(json.dumps(manifest, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(path)
    return 0

if __name__ == "__main__":
    raise SystemExit(main())
