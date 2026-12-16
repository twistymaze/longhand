---
title: Moving a git worktree leaves stale CARGO_MANIFEST_DIR paths in cached test binaries
date: 2026-12-13
category: build-errors
module: "Cargo workspace test binaries (crates/*)"
problem_type: build_error
component: tooling
severity: low
symptoms:
  - "After `git worktree move`, `cargo test --workspace` fails fixture tests with `Io(NotFound)`"
  - "Running `cargo test -p <crate>` individually passes after rebuilding"
root_cause: stale_build_cache
resolution_type: workflow_guidance
tags: [worktree, cargo, cargo-manifest-dir, cache, tests]
check: "none: stale test binary paths occur only after a manual git worktree move outside source code"
---

# Moving a git worktree leaves stale CARGO_MANIFEST_DIR paths in cached test binaries

## Problem

After `git worktree move`, cached Cargo test binaries still hold the previous checkout path baked in by `env!("CARGO_MANIFEST_DIR")`. Fixture-based tests (such as `audio-import` decode tests) fail with `Io(NotFound)` because the old directory no longer exists.

## Solution

- Prefer creating a new worktree instead of moving or renaming an existing one.
- If a worktree was moved, clean the workspace member crates before running tests:

```sh
cargo metadata --no-deps --format-version 1 | jq -r '.packages[].name' | xargs -n1 cargo clean -p
```
