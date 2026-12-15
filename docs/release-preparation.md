# Release preparation

The dry-run prepares, but never tags, publishes, signs, or uploads a
release. Channel (crates.io / Homebrew tap / GitHub Releases only) and
version are still to be decided.

The linux-x64 artifact is built and hashed on a local host:

```sh
python3 scripts/release_dry_run.py --build --output bench/results
python3 -m unittest scripts/test_release_dry_run.py
```

This writes `bench/results/release-manifest.json` with the real SHA-256 and
byte size of `target/release/loom-code`. The darwin-arm64 artifact is
produced by `.github/workflows/release.yml`, a manual `workflow_dispatch`
workflow that builds both platforms and uploads them with a SHA256 manifest
for inspection. Until that workflow runs, the manifest marks darwin-arm64
`pending_ci` and records no hash for it — a null hash is not evidence, and
no darwin hash is claimed before CI produces one.

There is no silent self-update; any future update mechanism must be
explicitly triggered by the user.
