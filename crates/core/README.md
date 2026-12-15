# loom-code-core

Core library for [loom-code](https://github.com/loom-community/loom-code): the model/tool loop, approval policy, budgets, session journal, and tools for a governance-first Rust coding assistant. Write, delete, execute, and network actions are approval-gated with the approved parameters bound to execution by canonical hash; every session is journaled for replay and rollback.

This crate is the engine; end users want the `loom-code` binary crate.
