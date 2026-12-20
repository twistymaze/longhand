---
title: A transcribe-cpp update left the old source revision in new notes
date: 2026-12-20
category: logic-errors
module: Recognition snapshots
problem_type: logic_error
component: service_layer
severity: medium
symptoms:
  - New notes named an earlier transcribe.cpp revision after an engine update.
root_cause: logic_error
resolution_type: code_fix
tags:
  - transcribe-cpp
  - recognition
  - dependency-update
---

`crates/models/src/recognition.rs` records the current transcribe.cpp revision
in the recognition snapshot when a note starts. A dependency update changes
the engine but does not change this constant. The old snapshot test compared
the result with the same constant, so it could not detect a stale value.

Use the published crate's `.cargo_vcs_info.json` to find the source commit for
the locked `transcribe-cpp` version. Update the current revision and retain the
previous recorded revision in the acceptance list when the new engine can
process the same model files. This lets queued notes continue to process.
The models test compares the reported revision with the expected source
commit for the locked version.
