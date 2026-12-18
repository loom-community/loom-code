# Real-device verification: v0.1.1

Date: 2026-12-18. Host: local Apple M5 Mac, macOS arm64. No model credential is stored in this document.

## Release acquisition

Downloaded directly from GitHub Release `v0.1.1`:

| Asset | Bytes | SHA-256 | Check |
| --- | ---: | --- | --- |
| `loom-code-darwin-arm64` | 7,703,824 | `d8e07f9c171195e167bf7d7c799ca6f66802e83dc92e89ebe497478b8e4d4d97` | Matches `SHA256SUMS.txt` |
| `loom-code_0.1.1_aarch64.dmg` | 4,081,984 | `82450fdb8515038e9dcaba916b8c0594e60e1d52bc0cffdabb4d49e405848a73` | Matches `SHA256SUMS.txt` |

The downloaded binary was used for all checks below; no local build was substituted.

## Startup and macOS packaging

- `loom-code-darwin-arm64 --version`: `loom-code 0.1.1`, exit 0.
- `loom-code-darwin-arm64 --help`: complete option list, exit 0.
- `xattr -l`: only `com.apple.provenance`; no `com.apple.quarantine` on curl-downloaded assets. No Gatekeeper bypass was performed. Browser-download quarantine behavior was not exercised.
- `hdiutil attach -nobrowse -readonly`: DMG checksums verified and mounted at `/Volumes/loom-code`. This verifies image integrity/mounting, not signed application installation.

## Real-model checks

A temporary git repository was created with a deliberately failing Rust test (`add` used subtraction while the test expected addition). The profile used the Alibaba Cloud MaaS compatible endpoint and `deepseek-v4.1-flash`; the credential was supplied only through a process environment variable.

The real-provider requests returned `provider HTTP 403 Forbidden`. This is an external provider authorization failure, not a successful model response. No loopback result was substituted. The provider-failure session journal audited successfully:

```json
{"verified":true,"events":5,"last_hash":"0f101a85e4100af077ea21a76e311780bbfc4beb813911490ed052855bbfc528"}
```

Because the model endpoint rejected the requests, the following real-model links remain unverified:

- ordinary conversation completion;
- read-only tool execution;
- approved write and denied write;
- test execution driven by the model;
- `/undo` after a successful model write.

## TUI probe

The release binary reached profile/credential validation when invoked without a terminal. With the temporary profile and environment credential, the non-terminal invocation failed with `Device not configured (os error 6)`. This confirms that an interactive terminal is required, but does not verify interactive key handling. A physical-terminal TUI walkthrough remains unverified.

## Findings and disposition

No product-code defect was established by these checks. The observed external-model failure is a provider HTTP 403 and was not “fixed” by changing product behavior or replacing the model with loopback. No new commit was made for a speculative provider workaround.

## Unverified items

- Browser-download quarantine and manual Gatekeeper approval.
- Real MaaS conversation/tool/write/approval/test/undo chain, blocked by provider 403.
- Physical-terminal TUI key interaction.
- Windows/Linux installation and runtime behavior on corresponding physical machines.
- Signing/notarization: artifacts remain unsigned and unnotarized.
