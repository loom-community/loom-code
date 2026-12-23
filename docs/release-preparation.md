# Release preparation

The dry-run prepares, but never tags, publishes, signs, or uploads a
release. Channel (crates.io / Homebrew tap / GitHub Releases only) and
version are still to be decided.

With `--build`, the supported host platform is built and hashed. On macOS
arm64 this is darwin-arm64; on Linux x64 this is linux-x64. The other platform
is left explicitly unbuilt or pending CI and receives no invented hash:

```sh
python3 scripts/release_dry_run.py --build --output bench/results
python3 -m unittest scripts/test_release_dry_run.py
```

This writes `bench/results/release-manifest.json` with the real SHA-256 and
byte size of the host artifact. `.github/workflows/release.yml` is a manual
`workflow_dispatch` workflow that builds both platforms and uploads them with
a SHA256 manifest for inspection. A platform not built by the current host or
CI run carries an explicit status and no hash.

There is no silent self-update; any future update mechanism must be
explicitly triggered by the user.
