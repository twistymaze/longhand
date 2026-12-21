---
title: CodeQL passed on a PR with no C++ files and failed on main
date: 2026-12-20
category: test-failures
module: CI
problem_type: test_failure
component: testing_framework
severity: medium
symptoms:
  - "Extraction failed: No source files found."
root_cause: config_error
resolution_type: config_change
tags: [codeql, ci]
---

[PR #143](https://github.com/twistymaze/longhand/pull/143) removed the last C++ sources and header with the NeMo helper. Both scans found zero source files and zero headers. The PR scan used a cached base database and accepted the empty result. The scan on `main` had to build a new base database and failed. The app build did not start this job. GitHub's CodeQL default setup did.

When the language set changes, check [CodeQL default setup](https://docs.github.com/en/code-security/how-tos/find-and-fix-code-vulnerabilities/manage-your-configuration/edit-default-setup) with a repository administrator. Remove only languages with no sources. Check coverage when a language returns. Verify the next scan, not the status of the old run.

`scripts/codeql-languages.test.ts` compares tracked paths with the expected settings for the five languages this repository has used. The test does not read GitHub settings or need an admin token. Update the list with the settings. Add a pattern for a new language.
