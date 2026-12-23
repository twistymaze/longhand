---
title: Check the inputs and coverage of a document review
date: 2026-12-23
category: workflow-issues
module: Compound Engineering in Devin
problem_type: workflow_issue
component: development_workflow
severity: medium
applies_when:
  - "A plan needs document review in Devin"
symptoms:
  - "Reviewers return short summaries without the evidence needed for synthesis"
  - "A cross-model reviewer replaces the regular reviewer for a role"
root_cause: missing_workflow_step
check: "none: repository checks cannot inspect the prompts, model routing or results of private child sessions"
---

# Check the inputs and coverage of a document review

The first Live Summary review limited each reviewer to a short list. It assigned the security and adversarial roles to different model selections. The lead could not compare the same judgment from separate runs or apply the full findings schema.

Use the dispatch and synthesis instructions of the installed skill. Record the document revision and map each role to its regular review and any additional peer passes. Check the actual returns against that map before handoff. Follow [Compound Engineering in Devin](../../../AGENTS.md#compound-engineering-in-devin) when the vendor tools are unavailable.
