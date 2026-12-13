# loom-code

`loom-code` is a TypeScript coding-agent project governed by the portable LOOM
specification and its cross-language conformance vectors.

## Status: M0

This repository currently contains only the Bun workspace, strict TypeScript
configuration, CI, and empty package boundaries for:

- `@loom-code/core`
- `@loom-code/tui`
- `@loom-code/cli`

No agent loop, tools, or TUI behavior is implemented in M0.

## Relationship to LOOM

LOOM is the governance and conformance source of truth. Future milestones will
vendor a released vector set and implement it without redefining policy,
journal, canonical JSON, or budget semantics in this repository.

## License

Apache-2.0. See [LICENSE](LICENSE).
