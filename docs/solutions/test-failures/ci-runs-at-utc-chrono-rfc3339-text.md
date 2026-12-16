---
title: CI runs at UTC, so tests that compare chrono RFC 3339 text fail only in CI
date: 2026-09-30
category: test-failures
module: "Rust timestamp serialization tests (crates/*)"
problem_type: test_failure
component: testing
severity: low
symptoms:
  - "A Rust test that compares serialized JSON timestamps against `at.to_rfc3339()` passes in a non-UTC local time zone and fails on CI"
root_cause: timezone_formatting_difference
resolution_type: test_fix
tags: [utc, chrono, serde, rfc3339, timezone, ci]
check: "none: whether an RFC 3339 string comparison is a wire-format test or an accidental local-timezone test depends on the test's intent"
---

# CI runs at UTC, so tests that compare chrono RFC 3339 text fail only in CI

## Problem

GitHub Actions runners use UTC. `serde` serializes a UTC `DateTime<FixedOffset>` with a `Z` suffix, while `to_rfc3339()` produces `+00:00`. A test that checks for `at.to_rfc3339()` in serialized JSON passes on a non-UTC developer machine and fails in CI.

## Solution

- Compare parsed `chrono` timestamps, not formatted RFC 3339 strings.
- For code that depends on time zones, pass explicit fixed offsets as test inputs so a single normal test run covers every zone.
- Do not add extra `TZ=UTC` test runs; write zone-independent tests instead.
