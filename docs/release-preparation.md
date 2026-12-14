# Release preparation

The network-free dry-run prepares, but never tags, publishes, signs, or uploads
the `darwin-arm64` and `linux-x64` release matrix.

```sh
python3 scripts/release_dry_run.py --output dist/release-dry-run
python3 -m unittest scripts/test_release_dry_run.py
```

Use `--build` only on a host with both Rust targets installed. The generated
`SHA256SUMS.json` records each locked Cargo build command and SHA-256 hash when
the binary exists; otherwise the hash is `null`.
